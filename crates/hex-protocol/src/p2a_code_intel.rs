//! ADE-CORE-P2 Wave P2-A wire DTOs: Scale-to-Zero LSP host, dual-segment RepoMap,
//! Fullstack Verify Pulse envelopes, and data-driven 90% shadow precompact status.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::cua_browser::ContentTrust;
use crate::primitives::{BotId, SafeU64, SessionId, Sha256Hex, WorkspaceScopeId};

/// Global hard ceiling on concurrent warm LSP child processes.
pub const MAX_LIVE_LSPS: u32 = 2;
/// Maximum locations returned by `LspGotoDefinition` or `LspFindReferences`.
pub const MAX_LSP_LOCATIONS: usize = 256;
/// Maximum UTF-8 bytes permitted in `LspHoverResult::contents_markdown` (`16 KiB`).
pub const MAX_LSP_HOVER_BYTES: usize = 16_384;
/// Maximum combined token budget across static L1 and dynamic L3 RepoMap segments.
pub const MAX_REPO_MAP_TOKENS: u32 = 1_024;
/// Maximum estimated tokens for the L1 static RepoMap segment.
pub const MAX_REPO_MAP_STATIC_TOKENS: u32 = 600;
/// Maximum estimated tokens for the L3 dynamic RepoMap segment.
pub const MAX_REPO_MAP_DYNAMIC_TOKENS: u32 = 400;
/// Maximum UTF-8 bytes for a single rendered RepoMap segment (`16 KiB`).
pub const MAX_REPO_MAP_BYTES: usize = 16_384;
/// Maximum mentioned relative paths accepted by `QueryRequest::GetRepoMap`.
pub const MAX_REPO_MAP_MENTIONED_PATHS: usize = 64;
/// Maximum root-cause cards in a single `VerifyPulseEnvelope`.
pub const MAX_VERIFY_PULSE_CARDS: usize = 32;
/// Maximum UTF-8 bytes rendered into L3 for a single `VerifyPulseEnvelope` (`2 KiB`).
pub const MAX_VERIFY_PULSE_RENDERED_BYTES: usize = 2_048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum LspLanguageId {
    Rust,
    TypeScript,
    JavaScript,
    Python,
    Go,
    Swift,
    ObjC,
    Cpp,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum LspInstanceState {
    #[default]
    Dormant,
    Starting,
    Warm,
    PersistingBeforeSleep,
    ShuttingDown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct LspPosition {
    pub line: u32,
    pub character: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct LspRange {
    pub start: LspPosition,
    pub end: LspPosition,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LspLocation {
    pub rel_path: String,
    pub range: LspRange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LspHoverResult {
    pub rel_path: String,
    pub position: LspPosition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contents_markdown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<LspRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_id: Option<LspLanguageId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LspInstanceSummary {
    pub workspace_scope_id: WorkspaceScopeId,
    pub language_id: LspLanguageId,
    #[serde(default)]
    pub state: LspInstanceState,
    #[serde(default)]
    pub rss_bytes: SafeU64,
    #[serde(default)]
    pub effective_ttl_ms: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at_ms: Option<SafeU64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LspHostStatus {
    #[serde(default)]
    pub max_live_lsps: u32,
    #[serde(default)]
    pub active_count: u32,
    #[serde(default)]
    pub instances: Vec<LspInstanceSummary>,
    #[serde(default)]
    pub symbol_cache_bytes: SafeU64,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum RepoMapSegmentKind {
    #[default]
    StaticL1,
    DynamicL3,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RepoMapSegment {
    #[serde(default)]
    pub kind: RepoMapSegmentKind,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub estimated_tokens: u32,
    #[serde(default)]
    pub file_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RepoMapSnapshot {
    pub workspace_scope_id: WorkspaceScopeId,
    #[serde(default)]
    pub head_oid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracked_tree_digest: Option<Sha256Hex>,
    #[serde(default)]
    pub static_segment: RepoMapSegment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_segment: Option<RepoMapSegment>,
    #[serde(default)]
    pub total_estimated_tokens: u32,
    #[serde(default)]
    pub used_warm_lsp: bool,
    #[serde(default)]
    pub generated_at_ms: SafeU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum VerifyPulseLayer {
    Compile,
    Server,
    Browser,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct VerifyPulseDiagnostic {
    pub layer: VerifyPulseLayer,
    #[serde(default)]
    pub at_ms: SafeU64,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub code_or_status: String,
    #[serde(default)]
    pub message: String,
    pub fingerprint: Sha256Hex,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RootCauseCard {
    #[serde(default)]
    pub trust: ContentTrust,
    pub primary: VerifyPulseDiagnostic,
    #[serde(default)]
    pub correlated_browser_symptoms: Vec<VerifyPulseDiagnostic>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VerifyPulseCircuitBreakerState {
    #[default]
    Armed,
    Tripped {
        #[serde(default)]
        repeated_rounds: u8,
        #[serde(default)]
        fingerprints: Vec<Sha256Hex>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct VerifyPulseEnvelope {
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    #[serde(default)]
    pub workspace_edit_gen: SafeU64,
    #[serde(default)]
    pub trust: ContentTrust,
    #[serde(default)]
    pub cards: Vec<RootCauseCard>,
    #[serde(default)]
    pub circuit_breaker: VerifyPulseCircuitBreakerState,
    #[serde(default)]
    pub rendered_l3_bytes: u32,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCacheProfile {
    #[default]
    Anthropic5m,
    Anthropic1h,
    OpenAiInMemory,
    OpenAi30m,
    OpenAi12h,
    OpenAi24h,
    GeminiImplicit5m,
    GeminiExplicit60m,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ShadowPrecompactPhase {
    #[default]
    Idle,
    Scheduled,
    Generating,
    Ready,
    Promoted,
    Discarded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ShadowPrecompactStatus {
    pub session_id: SessionId,
    pub bot_id: BotId,
    #[serde(default)]
    pub profile: ProviderCacheProfile,
    #[serde(default)]
    pub phase: ShadowPrecompactPhase,
    #[serde(default)]
    pub trigger_at_ms: SafeU64,
    #[serde(default)]
    pub cache_expires_at_ms: SafeU64,
    #[serde(default)]
    pub source_through_seq: SafeU64,
    #[serde(default)]
    pub workspace_generation: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capsule_sha256: Option<Sha256Hex>,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}
