//! D18 unified `Trigger` scheduler, `OSC 7501` `ProgramStatusUpdate`,
//! 4-segment cache-aligned `PromptEnvelope`, and 11-variant `ComposerCitation`.
//!
//! Security & loop-prevention cost model (fail-closed):
//! - False negative (rejecting a trigger above `max_depth` or over-budget citation):
//!   requires explicit user intervention or truncation.
//! - False positive (allowing recursive trigger self-excitation, mutating frozen
//!   prompt prefixes, or trusting raw DOM/terminal payloads): causes runaway loops,
//!   prefix cache collapse, or prompt injection.

use core::fmt;
use std::collections::BTreeMap;

use crate::cua::ContentTrust;
use crate::hash::{ContentDigest, Sha256};
use crate::id::{
    BotId, ExecutionHostId, MemoryId, Revision, Seq, SessionId, SoulRev, TurnId, UuidV7,
    WorkspaceScopeId,
};
use crate::time::{LogicalTime, TimestampMs};

/// Default recursive trigger depth ceiling preventing `A -> B -> A` feedback loops.
pub const MAX_TRIGGER_DEPTH: u8 = 3;

/// Default replay deduplication TTL (7 days in monotonic milliseconds).
pub const DEFAULT_REPLAY_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1_000;

/// Default coalesce window for unstarted duplicate burst triggers (15 seconds).
pub const DEFAULT_COALESCE_WINDOW_MS: u64 = 15_000;

/// Maximum sanitized character length for an `OSC 7501` [`ProgramStatusUpdate`].
pub const MAX_PROGRAM_STATUS_CHARS: usize = 256;

/// Maximum character count for [`ComposerCitation::Terminal`] excerpts.
pub const MAX_TERMINAL_CHARS: usize = 65_536;

/// Maximum character count for [`ComposerCitation::Element`] HTML excerpts.
pub const MAX_ELEMENT_HTML_CHARS: usize = 8_192;

/// Maximum annotation ID count for [`ComposerCitation::PreviewAnnotation`].
pub const MAX_PREVIEW_ANNOTATIONS: usize = 50;

/// Maximum character count for [`ComposerCitation::ReviewComment`] diff excerpts.
pub const MAX_REVIEW_DIFF_CHARS: usize = 32_768;

/// Origin class of a unified [`Trigger`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TriggerSource {
    Manual,
    Schedule,
    Webhook,
    RepoEvent,
    LifecycleHook,
}

/// Destination session routing of a unified [`Trigger`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TriggerTarget {
    ExistingSession(SessionId),
    SpawnChildSession { parent_session_id: SessionId },
}

/// Single unified automation trigger primitive carrying replay, coalesce, and depth metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub trigger_id: UuidV7,
    pub root_trigger_id: UuidV7,
    pub source: TriggerSource,
    pub target: TriggerTarget,
    pub replay_key: ContentDigest,
    pub coalesce_key: Option<String>,
    pub depth: u8,
    pub received_at: LogicalTime,
}

/// Outcome returned by [`TriggerScheduler::submit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerDecision {
    RejectedDepthExceeded {
        depth: u8,
        max_depth: u8,
    },
    RejectedDuplicateTriggerId {
        trigger_id: UuidV7,
    },
    DeduplicatedReplay {
        replay_key: ContentDigest,
    },
    Coalesced {
        pending_trigger_id: UuidV7,
        merged_count: u32,
    },
    Enqueued {
        trigger_id: UuidV7,
    },
}

/// Pending trigger bucket promoted to execution by [`TriggerScheduler::start_pending`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartedTrigger {
    pub trigger: Trigger,
    pub merged_count: u32,
    pub merged_trigger_ids: Vec<UuidV7>,
}

/// Errors returned by [`TriggerScheduler`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerError {
    PendingTriggerNotFound { trigger_id: UuidV7 },
}

impl fmt::Display for TriggerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PendingTriggerNotFound { trigger_id } => {
                write!(f, "pending trigger {trigger_id} not found")
            }
        }
    }
}

impl std::error::Error for TriggerError {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingTriggerBucket {
    trigger: Trigger,
    first_received_at: LogicalTime,
    merged_count: u32,
    merged_trigger_ids: Vec<UuidV7>,
}

/// Pure deterministic scheduler enforcing trigger depth limits, monotonic replay TTL
/// deduplication, and target-scoped unstarted-bucket coalescing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerScheduler {
    max_depth: u8,
    replay_ttl_ms: u64,
    coalesce_window_ms: u64,
    replay_cache: BTreeMap<ContentDigest, LogicalTime>,
    pending_by_id: BTreeMap<UuidV7, PendingTriggerBucket>,
    pending_coalesce_index: BTreeMap<(TriggerTarget, String), UuidV7>,
}

impl Default for TriggerScheduler {
    fn default() -> Self {
        Self::new(
            MAX_TRIGGER_DEPTH,
            DEFAULT_REPLAY_TTL_MS,
            DEFAULT_COALESCE_WINDOW_MS,
        )
    }
}

impl TriggerScheduler {
    #[must_use]
    pub fn new(max_depth: u8, replay_ttl_ms: u64, coalesce_window_ms: u64) -> Self {
        Self {
            max_depth,
            replay_ttl_ms,
            coalesce_window_ms,
            replay_cache: BTreeMap::new(),
            pending_by_id: BTreeMap::new(),
            pending_coalesce_index: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn max_depth(&self) -> u8 {
        self.max_depth
    }

    #[must_use]
    pub const fn replay_ttl_ms(&self) -> u64 {
        self.replay_ttl_ms
    }

    #[must_use]
    pub const fn coalesce_window_ms(&self) -> u64 {
        self.coalesce_window_ms
    }

    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending_by_id.len()
    }

    #[must_use]
    pub fn replay_cache_len(&self) -> usize {
        self.replay_cache.len()
    }

    /// Evaluates an inbound [`Trigger`] against depth, replay TTL, pending ID uniqueness,
    /// and target-scoped coalesce rules.
    ///
    /// Order of checks (fail-closed):
    /// 1. Depth ceiling (`trigger.depth > max_depth` rejected without mutating caches).
    /// 2. Prune expired replay keys (`now >= expires_at`); deduplicate matching `replay_key`.
    /// 3. Reject duplicate `trigger_id` already present in `pending_by_id` without mutating caches.
    /// 4. Record `replay_key` with `expires_at = now + replay_ttl_ms`.
    /// 5. Coalesce into an unstarted matching `(target, coalesce_key)` bucket within `coalesce_window_ms`.
    /// 6. Enqueue a fresh pending bucket.
    pub fn submit(&mut self, trigger: Trigger, now: LogicalTime) -> TriggerDecision {
        if trigger.depth > self.max_depth {
            return TriggerDecision::RejectedDepthExceeded {
                depth: trigger.depth,
                max_depth: self.max_depth,
            };
        }

        self.replay_cache.retain(|_, expires_at| now < *expires_at);

        if self.replay_cache.contains_key(&trigger.replay_key) {
            return TriggerDecision::DeduplicatedReplay {
                replay_key: trigger.replay_key,
            };
        }

        if self.pending_by_id.contains_key(&trigger.trigger_id) {
            return TriggerDecision::RejectedDuplicateTriggerId {
                trigger_id: trigger.trigger_id,
            };
        }

        let expires_at = now.saturating_add(self.replay_ttl_ms);
        self.replay_cache.insert(trigger.replay_key, expires_at);

        if let Some(ref key) = trigger.coalesce_key {
            let scoped_key = (trigger.target, key.clone());
            if let Some(&pending_id) = self.pending_coalesce_index.get(&scoped_key)
                && let Some(bucket) = self.pending_by_id.get_mut(&pending_id)
                && now >= bucket.first_received_at
                && now.saturating_sub(bucket.first_received_at) <= self.coalesce_window_ms
            {
                bucket.merged_count = bucket.merged_count.saturating_add(1);
                bucket.merged_trigger_ids.push(trigger.trigger_id);
                return TriggerDecision::Coalesced {
                    pending_trigger_id: pending_id,
                    merged_count: bucket.merged_count,
                };
            }
        }

        let trigger_id = trigger.trigger_id;
        if let Some(ref key) = trigger.coalesce_key {
            self.pending_coalesce_index
                .insert((trigger.target, key.clone()), trigger_id);
        }
        self.pending_by_id.insert(
            trigger_id,
            PendingTriggerBucket {
                trigger,
                first_received_at: now,
                merged_count: 1,
                merged_trigger_ids: vec![trigger_id],
            },
        );
        TriggerDecision::Enqueued { trigger_id }
    }

    /// Removes `trigger_id` from pending queues so it becomes in-flight and subsequent
    /// events with the same `(target, coalesce_key)` open a fresh pending bucket.
    pub fn start_pending(&mut self, trigger_id: UuidV7) -> Result<StartedTrigger, TriggerError> {
        let Some(bucket) = self.pending_by_id.remove(&trigger_id) else {
            return Err(TriggerError::PendingTriggerNotFound { trigger_id });
        };
        if let Some(ref key) = bucket.trigger.coalesce_key {
            let scoped_key = (bucket.trigger.target, key.clone());
            if self.pending_coalesce_index.get(&scoped_key) == Some(&trigger_id) {
                self.pending_coalesce_index.remove(&scoped_key);
            }
        }
        Ok(StartedTrigger {
            trigger: bucket.trigger,
            merged_count: bucket.merged_count,
            merged_trigger_ids: bucket.merged_trigger_ids,
        })
    }
}

/// Explicit trust classification for prompt citations and terminal status payloads.
///
/// Complements [`ContentTrust`] (additive without modifying `cua::ContentTrust`) and
/// implements `From<ContentTrust>` for seamless interop with browser annotations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PayloadTrust {
    UserAuthored,
    WorkspaceVerified,
    SystemMetadata,
    UntrustedOutput,
    UntrustedWebContent,
}

impl PayloadTrust {
    #[must_use]
    pub const fn is_untrusted(self) -> bool {
        matches!(self, Self::UntrustedOutput | Self::UntrustedWebContent)
    }
}

impl From<ContentTrust> for PayloadTrust {
    fn from(value: ContentTrust) -> Self {
        match value {
            ContentTrust::UntrustedWebContent => Self::UntrustedWebContent,
        }
    }
}

/// Sanitized, length-bounded value object parsed from PTY `OSC 7501` status updates.
///
/// Strictly tagged [`PayloadTrust::UntrustedOutput`] and never grants capabilities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramStatusUpdate {
    status_text: String,
    truncated: bool,
    trust: PayloadTrust,
    observed_at: LogicalTime,
}

impl ProgramStatusUpdate {
    /// Sanitizes raw `OSC 7501` payload text by stripping control characters, normalizing
    /// whitespace, and truncating to [`MAX_PROGRAM_STATUS_CHARS`].
    #[must_use]
    pub fn from_osc_7501(raw_payload: &str, observed_at: LogicalTime) -> Self {
        let mut cleaned = String::new();
        let mut prev_space = false;
        for ch in raw_payload.chars() {
            if ch == '\t' || ch == '\n' || ch == '\r' || ch == ' ' {
                if !prev_space && !cleaned.is_empty() {
                    cleaned.push(' ');
                    prev_space = true;
                }
            } else if !ch.is_control() {
                cleaned.push(ch);
                prev_space = false;
            }
        }
        let trimmed = cleaned.trim();
        let mut bounded = String::new();
        let mut truncated = false;
        for (count, ch) in trimmed.chars().enumerate() {
            if count >= MAX_PROGRAM_STATUS_CHARS {
                truncated = true;
                break;
            }
            bounded.push(ch);
        }
        Self {
            status_text: bounded,
            truncated,
            trust: PayloadTrust::UntrustedOutput,
            observed_at,
        }
    }

    #[must_use]
    pub fn status_text(&self) -> &str {
        &self.status_text
    }

    #[must_use]
    pub const fn was_truncated(&self) -> bool {
        self.truncated
    }

    #[must_use]
    pub const fn trust(&self) -> PayloadTrust {
        self.trust
    }

    #[must_use]
    pub const fn observed_at(&self) -> LogicalTime {
        self.observed_at
    }

    #[must_use]
    pub const fn grants_capabilities(&self) -> bool {
        false
    }
}

/// Validation errors for [`ComposerCitation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CitationError {
    EmptyField {
        field: &'static str,
    },
    InvalidLineRange {
        start: u32,
        end: u32,
    },
    TerminalExcerptTooLong {
        actual_chars: usize,
        max_chars: usize,
    },
    ElementHtmlTooLong {
        actual_chars: usize,
        max_chars: usize,
    },
    TooManyPreviewAnnotations {
        actual: usize,
        max: usize,
    },
    ReviewDiffTooLong {
        actual_chars: usize,
        max_chars: usize,
    },
    UntrustedWebContentRequired {
        actual: PayloadTrust,
    },
}

impl fmt::Display for CitationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyField { field } => write!(f, "citation field '{field}' must not be empty"),
            Self::InvalidLineRange { start, end } => {
                write!(f, "invalid citation line range {start}..={end}")
            }
            Self::TerminalExcerptTooLong {
                actual_chars,
                max_chars,
            } => write!(
                f,
                "terminal excerpt length {actual_chars} exceeds cap {max_chars}"
            ),
            Self::ElementHtmlTooLong {
                actual_chars,
                max_chars,
            } => write!(
                f,
                "element HTML excerpt length {actual_chars} exceeds cap {max_chars}"
            ),
            Self::TooManyPreviewAnnotations { actual, max } => write!(
                f,
                "preview annotation count {actual} exceeds cap {max}"
            ),
            Self::ReviewDiffTooLong {
                actual_chars,
                max_chars,
            } => write!(
                f,
                "review diff excerpt length {actual_chars} exceeds cap {max_chars}"
            ),
            Self::UntrustedWebContentRequired { actual } => write!(
                f,
                "citation requires PayloadTrust::UntrustedWebContent, got {actual:?}"
            ),
        }
    }
}

impl std::error::Error for CitationError {}

/// 11-variant strongly typed composer citation schema with ID references and trust tags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerCitation {
    Image {
        asset_id: String,
        mime_type: String,
        trust: PayloadTrust,
    },
    File {
        path_ref: String,
        line_range: Option<(u32, u32)>,
        content_digest: ContentDigest,
        trust: PayloadTrust,
    },
    Terminal {
        excerpt: String,
        truncated: bool,
        trust: PayloadTrust,
    },
    Element {
        selector: String,
        html_excerpt: String,
        trust: PayloadTrust,
    },
    PreviewAnnotation {
        annotation_ids: Vec<String>,
        trust: PayloadTrust,
    },
    ReviewComment {
        comment_id: String,
        file_ref: String,
        diff_excerpt: String,
        trust: PayloadTrust,
    },
    Mention {
        target_bot_id: BotId,
        trust: PayloadTrust,
    },
    Skill {
        skill_name: String,
        content_digest: ContentDigest,
        trust: PayloadTrust,
    },
    SessionRef {
        session_id: SessionId,
        up_to_seq: Seq,
        trust: PayloadTrust,
    },
    Environment {
        host_id: ExecutionHostId,
        workspace_scope_id: Option<WorkspaceScopeId>,
        trust: PayloadTrust,
    },
    ResponseRef {
        session_id: SessionId,
        turn_id: TurnId,
        seq: Seq,
        trust: PayloadTrust,
    },
}

impl ComposerCitation {
    #[must_use]
    pub const fn trust(&self) -> PayloadTrust {
        match self {
            Self::Image { trust, .. }
            | Self::File { trust, .. }
            | Self::Terminal { trust, .. }
            | Self::Element { trust, .. }
            | Self::PreviewAnnotation { trust, .. }
            | Self::ReviewComment { trust, .. }
            | Self::Mention { trust, .. }
            | Self::Skill { trust, .. }
            | Self::SessionRef { trust, .. }
            | Self::Environment { trust, .. }
            | Self::ResponseRef { trust, .. } => *trust,
        }
    }

    /// Validates non-empty identifiers, character/count caps, and mandatory
    /// [`PayloadTrust::UntrustedWebContent`] on `Element` and `PreviewAnnotation`.
    pub fn validate(&self) -> Result<(), CitationError> {
        match self {
            Self::Image {
                asset_id,
                mime_type,
                ..
            } => {
                if asset_id.trim().is_empty() {
                    return Err(CitationError::EmptyField { field: "asset_id" });
                }
                if mime_type.trim().is_empty() {
                    return Err(CitationError::EmptyField { field: "mime_type" });
                }
                Ok(())
            }
            Self::File {
                path_ref,
                line_range,
                ..
            } => {
                if path_ref.trim().is_empty() {
                    return Err(CitationError::EmptyField { field: "path_ref" });
                }
                if let Some((start, end)) = *line_range
                    && (start == 0 || start > end)
                {
                    return Err(CitationError::InvalidLineRange { start, end });
                }
                Ok(())
            }
            Self::Terminal { excerpt, .. } => {
                let actual_chars = excerpt.chars().count();
                if actual_chars > MAX_TERMINAL_CHARS {
                    return Err(CitationError::TerminalExcerptTooLong {
                        actual_chars,
                        max_chars: MAX_TERMINAL_CHARS,
                    });
                }
                Ok(())
            }
            Self::Element {
                selector,
                html_excerpt,
                trust,
            } => {
                if *trust != PayloadTrust::UntrustedWebContent {
                    return Err(CitationError::UntrustedWebContentRequired { actual: *trust });
                }
                if selector.trim().is_empty() {
                    return Err(CitationError::EmptyField { field: "selector" });
                }
                let actual_chars = html_excerpt.chars().count();
                if actual_chars > MAX_ELEMENT_HTML_CHARS {
                    return Err(CitationError::ElementHtmlTooLong {
                        actual_chars,
                        max_chars: MAX_ELEMENT_HTML_CHARS,
                    });
                }
                Ok(())
            }
            Self::PreviewAnnotation {
                annotation_ids,
                trust,
            } => {
                if *trust != PayloadTrust::UntrustedWebContent {
                    return Err(CitationError::UntrustedWebContentRequired { actual: *trust });
                }
                if annotation_ids.is_empty() {
                    return Err(CitationError::EmptyField {
                        field: "annotation_ids",
                    });
                }
                if annotation_ids.len() > MAX_PREVIEW_ANNOTATIONS {
                    return Err(CitationError::TooManyPreviewAnnotations {
                        actual: annotation_ids.len(),
                        max: MAX_PREVIEW_ANNOTATIONS,
                    });
                }
                if annotation_ids.iter().any(|id| id.trim().is_empty()) {
                    return Err(CitationError::EmptyField {
                        field: "annotation_ids[]",
                    });
                }
                Ok(())
            }
            Self::ReviewComment {
                comment_id,
                file_ref,
                diff_excerpt,
                ..
            } => {
                if comment_id.trim().is_empty() {
                    return Err(CitationError::EmptyField {
                        field: "comment_id",
                    });
                }
                if file_ref.trim().is_empty() {
                    return Err(CitationError::EmptyField { field: "file_ref" });
                }
                let actual_chars = diff_excerpt.chars().count();
                if actual_chars > MAX_REVIEW_DIFF_CHARS {
                    return Err(CitationError::ReviewDiffTooLong {
                        actual_chars,
                        max_chars: MAX_REVIEW_DIFF_CHARS,
                    });
                }
                Ok(())
            }
            Self::Skill { skill_name, .. } => {
                if skill_name.trim().is_empty() {
                    return Err(CitationError::EmptyField {
                        field: "skill_name",
                    });
                }
                Ok(())
            }
            Self::Environment { host_id, .. } => {
                if host_id.as_str().trim().is_empty() {
                    return Err(CitationError::EmptyField { field: "host_id" });
                }
                Ok(())
            }
            Self::Mention { .. } | Self::SessionRef { .. } | Self::ResponseRef { .. } => Ok(()),
        }
    }
}

/// Segment L0: frozen constitution & lexicographically sorted tool digests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct L0Frozen {
    soul_rev: SoulRev,
    constitution_text: String,
    sorted_tool_digests: Vec<(String, ContentDigest)>,
    digest: ContentDigest,
}

impl L0Frozen {
    /// Sorts `tool_digests` deterministically by tool name (then digest) and computes SHA-256.
    #[must_use]
    pub fn new(
        soul_rev: SoulRev,
        constitution_text: impl Into<String>,
        mut tool_digests: Vec<(String, ContentDigest)>,
    ) -> Self {
        let constitution_text = constitution_text.into();
        tool_digests.sort_unstable();

        let mut hasher = Sha256::new();
        hasher.update(b"hex-prompt-l0-v1\0");
        hasher.update(&soul_rev.get().to_be_bytes());
        hasher.update_len_prefixed(constitution_text.as_bytes());
        hasher.update(&(tool_digests.len() as u64).to_be_bytes());
        for (tool_name, tool_digest) in &tool_digests {
            hasher.update_len_prefixed(tool_name.as_bytes());
            hasher.update(tool_digest.as_bytes());
        }
        let digest = hasher.finalize();

        Self {
            soul_rev,
            constitution_text,
            sorted_tool_digests: tool_digests,
            digest,
        }
    }

    #[must_use]
    pub const fn soul_rev(&self) -> SoulRev {
        self.soul_rev
    }

    #[must_use]
    pub fn constitution_text(&self) -> &str {
        &self.constitution_text
    }

    #[must_use]
    pub fn sorted_tool_digests(&self) -> &[(String, ContentDigest)] {
        &self.sorted_tool_digests
    }

    #[must_use]
    pub const fn digest(&self) -> ContentDigest {
        self.digest
    }
}

/// Segment L1: content-hash versioned workspace/bot memory block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct L1VersionedMemory {
    workspace_scope_id: Option<WorkspaceScopeId>,
    entry_versions: Vec<(MemoryId, Revision, ContentDigest)>,
    rendered_block: String,
    digest: ContentDigest,
}

impl L1VersionedMemory {
    #[must_use]
    pub fn new(
        workspace_scope_id: Option<WorkspaceScopeId>,
        entry_versions: Vec<(MemoryId, Revision, ContentDigest)>,
        rendered_block: impl Into<String>,
    ) -> Self {
        let rendered_block = rendered_block.into();
        let mut hasher = Sha256::new();
        hasher.update(b"hex-prompt-l1-v1\0");
        match workspace_scope_id {
            Some(scope) => {
                hasher.update(&[1]);
                hasher.update(scope.digest().as_bytes());
            }
            None => hasher.update(&[0]),
        }
        hasher.update(&(entry_versions.len() as u64).to_be_bytes());
        for (mem_id, rev, content_digest) in &entry_versions {
            hasher.update(mem_id.as_uuid().as_bytes());
            hasher.update(&rev.get().to_be_bytes());
            hasher.update(content_digest.as_bytes());
        }
        hasher.update_len_prefixed(rendered_block.as_bytes());
        let digest = hasher.finalize();

        Self {
            workspace_scope_id,
            entry_versions,
            rendered_block,
            digest,
        }
    }

    #[must_use]
    pub const fn workspace_scope_id(&self) -> Option<WorkspaceScopeId> {
        self.workspace_scope_id
    }

    #[must_use]
    pub fn entry_versions(&self) -> &[(MemoryId, Revision, ContentDigest)] {
        &self.entry_versions
    }

    #[must_use]
    pub fn rendered_block(&self) -> &str {
        &self.rendered_block
    }

    #[must_use]
    pub const fn digest(&self) -> ContentDigest {
        self.digest
    }
}

/// Persisted compaction/handoff summary anchor embedded at the base of [`L2AppendOnly`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactionAnchor {
    pub through_seq: Seq,
    pub summary_digest: ContentDigest,
}

/// Single immutable committed entry inside [`L2AppendOnly`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppendOnlyEntry {
    pub seq: Seq,
    pub content_digest: ContentDigest,
    pub rendered_text: String,
}

/// Errors produced by [`L2AppendOnly`] and [`PromptEnvelope`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptEnvelopeError {
    NonMonotonicSeq {
        attempted: Seq,
        high_watermark: Seq,
    },
    InvalidCitation {
        index: usize,
        error: CitationError,
    },
}

impl fmt::Display for PromptEnvelopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonMonotonicSeq {
                attempted,
                high_watermark,
            } => write!(
                f,
                "append-only L2 rejected seq {attempted} <= high_watermark {high_watermark}"
            ),
            Self::InvalidCitation { index, error } => {
                write!(f, "invalid citation at index {index}: {error}")
            }
        }
    }
}

impl std::error::Error for PromptEnvelopeError {}

/// Segment L2: strictly append-only committed history anchored by optional compaction summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct L2AppendOnly {
    high_watermark: Seq,
    compaction_anchor: Option<CompactionAnchor>,
    entries: Vec<AppendOnlyEntry>,
    digest: ContentDigest,
}

impl L2AppendOnly {
    #[must_use]
    pub fn new(compaction_anchor: Option<CompactionAnchor>) -> Self {
        let high_watermark = compaction_anchor.map_or(Seq::ZERO, |a| a.through_seq);
        let entries = Vec::new();
        let digest = Self::compute_digest(compaction_anchor, &entries);
        Self {
            high_watermark,
            compaction_anchor,
            entries,
            digest,
        }
    }

    fn compute_digest(
        compaction_anchor: Option<CompactionAnchor>,
        entries: &[AppendOnlyEntry],
    ) -> ContentDigest {
        let mut hasher = Sha256::new();
        hasher.update(b"hex-prompt-l2-v1\0");
        match compaction_anchor {
            Some(anchor) => {
                hasher.update(&[1]);
                hasher.update(&anchor.through_seq.get().to_be_bytes());
                hasher.update(anchor.summary_digest.as_bytes());
            }
            None => hasher.update(&[0]),
        }
        hasher.update(&(entries.len() as u64).to_be_bytes());
        for entry in entries {
            hasher.update(&entry.seq.get().to_be_bytes());
            hasher.update(entry.content_digest.as_bytes());
            hasher.update_len_prefixed(entry.rendered_text.as_bytes());
        }
        hasher.finalize()
    }

    /// Appends an entry strictly requiring `entry.seq > high_watermark`.
    pub fn append_entry(&mut self, entry: AppendOnlyEntry) -> Result<(), PromptEnvelopeError> {
        if entry.seq <= self.high_watermark {
            return Err(PromptEnvelopeError::NonMonotonicSeq {
                attempted: entry.seq,
                high_watermark: self.high_watermark,
            });
        }
        self.high_watermark = entry.seq;
        self.entries.push(entry);
        self.digest = Self::compute_digest(self.compaction_anchor, &self.entries);
        Ok(())
    }

    #[must_use]
    pub const fn high_watermark(&self) -> Seq {
        self.high_watermark
    }

    #[must_use]
    pub const fn compaction_anchor(&self) -> Option<CompactionAnchor> {
        self.compaction_anchor
    }

    #[must_use]
    pub fn entries(&self) -> &[AppendOnlyEntry] {
        &self.entries
    }

    #[must_use]
    pub const fn digest(&self) -> ContentDigest {
        self.digest
    }
}

/// Segment L3: volatile per-turn tail (wall clock, git dirty summary, quota notice, current input).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct L3Volatile {
    pub observed_at: TimestampMs,
    pub git_dirty_summary: Option<String>,
    pub quota_warning: Option<String>,
    pub current_user_input: String,
    pub citations: Vec<ComposerCitation>,
}

/// Prefix cache key composed strictly from L0, L1, and L2 digests (excluding L3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PromptCacheKey {
    pub l0_digest: ContentDigest,
    pub l1_digest: ContentDigest,
    pub l2_digest: ContentDigest,
}

/// Result of [`detect_cache_regression`] comparing prefix digests against reported cache reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheRegressionSignal {
    CacheHitHealthy,
    PrefixChangedExpectedMiss {
        l0_changed: bool,
        l1_changed: bool,
    },
    UnexpectedPrefixCacheMiss {
        unchanged_l0: ContentDigest,
        unchanged_l1: ContentDigest,
        observed_cache_read_tokens: u64,
    },
}

/// Detects unexpected prompt-cache misses when frozen L0 and versioned L1 digests are unchanged.
#[must_use]
pub fn detect_cache_regression(
    prev_key: &PromptCacheKey,
    curr_key: &PromptCacheKey,
    cache_read_tokens: u64,
) -> CacheRegressionSignal {
    let l0_changed = prev_key.l0_digest != curr_key.l0_digest;
    let l1_changed = prev_key.l1_digest != curr_key.l1_digest;
    if l0_changed || l1_changed {
        return CacheRegressionSignal::PrefixChangedExpectedMiss {
            l0_changed,
            l1_changed,
        };
    }
    if cache_read_tokens == 0 {
        CacheRegressionSignal::UnexpectedPrefixCacheMiss {
            unchanged_l0: curr_key.l0_digest,
            unchanged_l1: curr_key.l1_digest,
            observed_cache_read_tokens: 0,
        }
    } else {
        CacheRegressionSignal::CacheHitHealthy
    }
}

/// Fixed 4-segment cache-aligned prompt envelope (`L0Frozen -> L1VersionedMemory -> L2AppendOnly -> L3Volatile`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptEnvelope {
    l0: L0Frozen,
    l1: L1VersionedMemory,
    l2: L2AppendOnly,
    l3: L3Volatile,
}

impl PromptEnvelope {
    pub fn new(
        l0: L0Frozen,
        l1: L1VersionedMemory,
        l2: L2AppendOnly,
        l3: L3Volatile,
    ) -> Result<Self, PromptEnvelopeError> {
        Self::validate_citations(&l3.citations)?;
        Ok(Self { l0, l1, l2, l3 })
    }

    fn validate_citations(citations: &[ComposerCitation]) -> Result<(), PromptEnvelopeError> {
        for (index, citation) in citations.iter().enumerate() {
            if let Err(error) = citation.validate() {
                return Err(PromptEnvelopeError::InvalidCitation { index, error });
            }
        }
        Ok(())
    }

    #[must_use]
    pub const fn l0(&self) -> &L0Frozen {
        &self.l0
    }

    #[must_use]
    pub const fn l1(&self) -> &L1VersionedMemory {
        &self.l1
    }

    #[must_use]
    pub const fn l2(&self) -> &L2AppendOnly {
        &self.l2
    }

    #[must_use]
    pub const fn l3(&self) -> &L3Volatile {
        &self.l3
    }

    /// Replaces the volatile L3 tail without touching L0, L1, or L2 cache digests.
    pub fn replace_volatile(&mut self, l3: L3Volatile) -> Result<(), PromptEnvelopeError> {
        Self::validate_citations(&l3.citations)?;
        self.l3 = l3;
        Ok(())
    }

    /// Appends a monotonic entry into L2 without altering L0 or L1.
    pub fn append_l2(&mut self, entry: AppendOnlyEntry) -> Result<(), PromptEnvelopeError> {
        self.l2.append_entry(entry)
    }

    #[must_use]
    pub const fn cache_key(&self) -> PromptCacheKey {
        PromptCacheKey {
            l0_digest: self.l0.digest(),
            l1_digest: self.l1.digest(),
            l2_digest: self.l2.digest(),
        }
    }

    #[must_use]
    pub const fn segment_order(&self) -> [&'static str; 4] {
        [
            "L0Frozen",
            "L1VersionedMemory",
            "L2AppendOnly",
            "L3Volatile",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256;
    use crate::id::{DeterministicIdGen, IdGen};

    #[test]
    fn trigger_scheduler_enforces_depth_first_replay_ttl_and_coalesce_isolation()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 20);
        let session = SessionId::generate(&mut id_gen);
        let root = id_gen.next_uuid_v7();
        let mut scheduler = TriggerScheduler::default();

        // Depth > 3 rejected BEFORE touching replay cache
        let too_deep = Trigger {
            trigger_id: id_gen.next_uuid_v7(),
            root_trigger_id: root,
            source: TriggerSource::LifecycleHook,
            target: TriggerTarget::ExistingSession(session),
            replay_key: sha256(b"evt-1"),
            coalesce_key: Some("pr-42".to_owned()),
            depth: MAX_TRIGGER_DEPTH + 1,
            received_at: LogicalTime::new(100),
        };
        assert_eq!(
            scheduler.submit(too_deep, LogicalTime::new(100)),
            TriggerDecision::RejectedDepthExceeded {
                depth: 4,
                max_depth: 3,
            }
        );
        assert_eq!(scheduler.replay_cache_len(), 0);
        assert_eq!(scheduler.pending_count(), 0);

        // Same replay_key at valid depth now succeeds
        let t1_id = id_gen.next_uuid_v7();
        let t1 = Trigger {
            trigger_id: t1_id,
            root_trigger_id: root,
            source: TriggerSource::Webhook,
            target: TriggerTarget::ExistingSession(session),
            replay_key: sha256(b"evt-1"),
            coalesce_key: Some("pr-42".to_owned()),
            depth: 1,
            received_at: LogicalTime::new(100),
        };
        assert_eq!(
            scheduler.submit(t1.clone(), LogicalTime::new(100)),
            TriggerDecision::Enqueued { trigger_id: t1_id }
        );

        // Exact replay_key deduplicated within 7d TTL
        assert_eq!(
            scheduler.submit(t1, LogicalTime::new(200)),
            TriggerDecision::DeduplicatedReplay {
                replay_key: sha256(b"evt-1"),
            }
        );

        // Distinct replay_key with same coalesce_key within 15s coalesces
        let t2 = Trigger {
            trigger_id: id_gen.next_uuid_v7(),
            root_trigger_id: root,
            source: TriggerSource::Webhook,
            target: TriggerTarget::ExistingSession(session),
            replay_key: sha256(b"evt-2"),
            coalesce_key: Some("pr-42".to_owned()),
            depth: 1,
            received_at: LogicalTime::new(5_000),
        };
        assert_eq!(
            scheduler.submit(t2, LogicalTime::new(5_000)),
            TriggerDecision::Coalesced {
                pending_trigger_id: t1_id,
                merged_count: 2,
            }
        );

        // Starting pending removes it from coalesce map
        let started = scheduler.start_pending(t1_id)?;
        assert_eq!(started.merged_count, 2);
        assert_eq!(scheduler.pending_count(), 0);

        // Next event with same coalesce_key starts a fresh bucket
        let t3_id = id_gen.next_uuid_v7();
        let t3 = Trigger {
            trigger_id: t3_id,
            root_trigger_id: root,
            source: TriggerSource::Webhook,
            target: TriggerTarget::ExistingSession(session),
            replay_key: sha256(b"evt-3"),
            coalesce_key: Some("pr-42".to_owned()),
            depth: 1,
            received_at: LogicalTime::new(6_000),
        };
        assert_eq!(
            scheduler.submit(t3, LogicalTime::new(6_000)),
            TriggerDecision::Enqueued { trigger_id: t3_id }
        );

        // After replay TTL expires, evt-1 is accepted again
        let t4_id = id_gen.next_uuid_v7();
        let t4 = Trigger {
            trigger_id: t4_id,
            root_trigger_id: root,
            source: TriggerSource::Webhook,
            target: TriggerTarget::ExistingSession(session),
            replay_key: sha256(b"evt-1"),
            coalesce_key: None,
            depth: 0,
            received_at: LogicalTime::new(100 + DEFAULT_REPLAY_TTL_MS),
        };
        assert_eq!(
            scheduler.submit(t4, LogicalTime::new(100 + DEFAULT_REPLAY_TTL_MS)),
            TriggerDecision::Enqueued { trigger_id: t4_id }
        );

        // Same coalesce_key on a distinct session NEVER cross-coalesces
        let other_session = SessionId::generate(&mut id_gen);
        let t_other_id = id_gen.next_uuid_v7();
        let t_other = Trigger {
            trigger_id: t_other_id,
            root_trigger_id: root,
            source: TriggerSource::Webhook,
            target: TriggerTarget::ExistingSession(other_session),
            replay_key: sha256(b"evt-other-session"),
            coalesce_key: Some("pr-42".to_owned()),
            depth: 1,
            received_at: LogicalTime::new(6_500),
        };
        assert_eq!(
            scheduler.submit(t_other, LogicalTime::new(6_500)),
            TriggerDecision::Enqueued {
                trigger_id: t_other_id,
            }
        );

        // Duplicate pending trigger_id with fresh replay_key is rejected without mutating replay cache
        let cache_before = scheduler.replay_cache_len();
        let dup_id_trigger = Trigger {
            trigger_id: t_other_id,
            root_trigger_id: root,
            source: TriggerSource::Webhook,
            target: TriggerTarget::ExistingSession(other_session),
            replay_key: sha256(b"evt-fresh-dup-id"),
            coalesce_key: None,
            depth: 0,
            received_at: LogicalTime::new(6_600),
        };
        assert_eq!(
            scheduler.submit(dup_id_trigger, LogicalTime::new(6_600)),
            TriggerDecision::RejectedDuplicateTriggerId {
                trigger_id: t_other_id,
            }
        );
        assert_eq!(scheduler.replay_cache_len(), cache_before);
        Ok(())
    }

    #[test]
    fn prompt_envelope_preserves_prefix_stability_and_validates_all_11_citations()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 21);
        let l0_a = L0Frozen::new(
            SoulRev::initial(),
            "constitution",
            vec![
                ("z_tool".to_owned(), sha256(b"z")),
                ("a_tool".to_owned(), sha256(b"a")),
            ],
        );
        let l0_b = L0Frozen::new(
            SoulRev::initial(),
            "constitution",
            vec![
                ("a_tool".to_owned(), sha256(b"a")),
                ("z_tool".to_owned(), sha256(b"z")),
            ],
        );
        assert_eq!(l0_a.digest(), l0_b.digest());

        let l1 = L1VersionedMemory::new(
            Some(WorkspaceScopeId::from_digest(sha256(b"ws"))),
            vec![(MemoryId::generate(&mut id_gen), Revision::initial(), sha256(b"mem"))],
            "memory block",
        );
        let mut l2 = L2AppendOnly::new(None);
        l2.append_entry(AppendOnlyEntry {
            seq: Seq::new(1),
            content_digest: sha256(b"hello"),
            rendered_text: "hello".to_owned(),
        })?;
        // Out-of-order / duplicate rejected
        assert_eq!(
            l2.append_entry(AppendOnlyEntry {
                seq: Seq::new(1),
                content_digest: sha256(b"rewrite"),
                rendered_text: "rewrite".to_owned(),
            }),
            Err(PromptEnvelopeError::NonMonotonicSeq {
                attempted: Seq::new(1),
                high_watermark: Seq::new(1),
            })
        );

        let all_eleven = vec![
            ComposerCitation::Image {
                asset_id: "img-1".to_owned(),
                mime_type: "image/png".to_owned(),
                trust: PayloadTrust::UserAuthored,
            },
            ComposerCitation::File {
                path_ref: "src/lib.rs".to_owned(),
                line_range: Some((1, 20)),
                content_digest: sha256(b"file"),
                trust: PayloadTrust::WorkspaceVerified,
            },
            ComposerCitation::Terminal {
                excerpt: "cargo test ok".to_owned(),
                truncated: false,
                trust: PayloadTrust::UntrustedOutput,
            },
            ComposerCitation::Element {
                selector: "button.submit".to_owned(),
                html_excerpt: "<button>Go</button>".to_owned(),
                trust: PayloadTrust::from(ContentTrust::UntrustedWebContent),
            },
            ComposerCitation::PreviewAnnotation {
                annotation_ids: vec!["ann-1".to_owned()],
                trust: PayloadTrust::UntrustedWebContent,
            },
            ComposerCitation::ReviewComment {
                comment_id: "rc-1".to_owned(),
                file_ref: "src/lib.rs".to_owned(),
                diff_excerpt: "+let x = 1;".to_owned(),
                trust: PayloadTrust::UntrustedOutput,
            },
            ComposerCitation::Mention {
                target_bot_id: BotId::generate(&mut id_gen),
                trust: PayloadTrust::UserAuthored,
            },
            ComposerCitation::Skill {
                skill_name: "rust-audit".to_owned(),
                content_digest: sha256(b"skill"),
                trust: PayloadTrust::WorkspaceVerified,
            },
            ComposerCitation::SessionRef {
                session_id: SessionId::generate(&mut id_gen),
                up_to_seq: Seq::new(5),
                trust: PayloadTrust::SystemMetadata,
            },
            ComposerCitation::Environment {
                host_id: ExecutionHostId::local_host(),
                workspace_scope_id: None,
                trust: PayloadTrust::SystemMetadata,
            },
            ComposerCitation::ResponseRef {
                session_id: SessionId::generate(&mut id_gen),
                turn_id: TurnId::generate(&mut id_gen),
                seq: Seq::new(2),
                trust: PayloadTrust::SystemMetadata,
            },
        ];

        let mut env = PromptEnvelope::new(
            l0_a,
            l1,
            l2,
            L3Volatile {
                observed_at: TimestampMs::new(100),
                git_dirty_summary: Some("1 modified".to_owned()),
                quota_warning: None,
                current_user_input: "turn 1".to_owned(),
                citations: all_eleven,
            },
        )?;
        let key_before = env.cache_key();

        // Mutating L3 volatile never changes L0, L1, or L2 cache keys
        env.replace_volatile(L3Volatile {
            observed_at: TimestampMs::new(999_999),
            git_dirty_summary: Some("5 modified".to_owned()),
            quota_warning: Some("low".to_owned()),
            current_user_input: "turn 2".to_owned(),
            citations: vec![],
        })?;
        let key_after = env.cache_key();
        assert_eq!(key_before, key_after);

        // Cache regression flagged when L0/L1 unchanged and cache_read_tokens == 0
        assert!(matches!(
            detect_cache_regression(&key_before, &key_after, 0),
            CacheRegressionSignal::UnexpectedPrefixCacheMiss { .. }
        ));
        assert_eq!(
            detect_cache_regression(&key_before, &key_after, 4096),
            CacheRegressionSignal::CacheHitHealthy
        );

        // Element with wrong trust rejected
        let bad_element = ComposerCitation::Element {
            selector: "div".to_owned(),
            html_excerpt: "<div/>".to_owned(),
            trust: PayloadTrust::UserAuthored,
        };
        assert_eq!(
            bad_element.validate(),
            Err(CitationError::UntrustedWebContentRequired {
                actual: PayloadTrust::UserAuthored,
            })
        );

        // ProgramStatusUpdate sanitizes control chars, caps length, and grants no capabilities
        let raw = format!("\x1b[31mbuilding\x07\n{}", "x".repeat(300));
        let status = ProgramStatusUpdate::from_osc_7501(&raw, LogicalTime::new(50));
        assert!(status.was_truncated());
        assert_eq!(status.status_text().chars().count(), MAX_PROGRAM_STATUS_CHARS);
        assert!(!status.status_text().chars().any(char::is_control));
        assert_eq!(status.trust(), PayloadTrust::UntrustedOutput);
        assert!(!status.grants_capabilities());
        Ok(())
    }
}
