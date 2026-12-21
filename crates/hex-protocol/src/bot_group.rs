//! View 2: Bot, Group, FallbackChain CRUD, AI-native Describe-to-Assemble drafts,
//! Soul hot-editing & polish, and dual-layer memory contracts.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{
    BackendId, BotId, ConnectorId, DraftId, FallbackChainId, GroupId, McpServerId, MemoryId,
    ProtocolError, SafeU64, Sha256Hex, TurnId, WorkspaceScopeId,
};
use crate::w35_hiring_voice::{DoubaoTtsResourceId, MAX_SPEAKER_ID_BYTES, TtsEngineId};

/// Default memory undo toast window in milliseconds (`5s` per Z0-SPEC).
pub const MEMORY_UNDO_WINDOW_MS: u64 = 5_000;
pub const MAX_PERSONA_STYLE_BYTES: usize = 1_024;
pub const MIN_BOT_SPEECH_RATE: i16 = -50;
pub const MAX_BOT_SPEECH_RATE: i16 = 100;
pub const MIN_BOT_LOUDNESS_RATE: i16 = -50;
pub const MAX_BOT_LOUDNESS_RATE: i16 = 100;
pub const MIN_BOT_EMOTION_SCALE_TENTHS: u8 = 10;
pub const MAX_BOT_EMOTION_SCALE_TENTHS: u8 = 15;
pub const MAX_BOT_TONE_HINT_BYTES: usize = 160;

const fn default_emotion_tenths() -> u8 {
    MIN_BOT_EMOTION_SCALE_TENTHS
}

/// Per-Bot speech synthesis voice profile attached to [`PersonaOverlay`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BotVoiceProfile {
    pub tts_engine: TtsEngineId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doubao_resource_id: Option<DoubaoTtsResourceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_id: Option<String>,
    #[serde(default)]
    pub speech_rate: i16,
    #[serde(default)]
    pub loudness_rate: i16,
    #[serde(default = "default_emotion_tenths")]
    pub emotion_scale_tenths: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_hint: Option<String>,
}

impl BotVoiceProfile {
    #[must_use]
    pub fn validate(&self) -> bool {
        (MIN_BOT_SPEECH_RATE..=MAX_BOT_SPEECH_RATE).contains(&self.speech_rate)
            && (MIN_BOT_LOUDNESS_RATE..=MAX_BOT_LOUDNESS_RATE).contains(&self.loudness_rate)
            && (MIN_BOT_EMOTION_SCALE_TENTHS..=MAX_BOT_EMOTION_SCALE_TENTHS)
                .contains(&self.emotion_scale_tenths)
            && self.speaker_id.as_deref().is_none_or(|s| {
                !s.trim().is_empty()
                    && s.len() <= MAX_SPEAKER_ID_BYTES
                    && !s.chars().any(char::is_control)
            })
            && self.tone_hint.as_deref().is_none_or(|t| {
                t.len() <= MAX_BOT_TONE_HINT_BYTES
                    && !t
                        .chars()
                        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            })
    }
}

/// Orthogonal conversational persona overlay isolated from `WorkSoul` (`Bot.soul`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct PersonaOverlay {
    pub enabled: bool,
    pub calm_mode: bool,
    pub style_markdown: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_profile: Option<BotVoiceProfile>,
    pub persona_rev: SafeU64,
}

impl PersonaOverlay {
    #[must_use]
    pub fn validate(&self) -> bool {
        self.style_markdown.len() <= MAX_PERSONA_STYLE_BYTES
            && !self
                .style_markdown
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            && self
                .voice_profile
                .as_ref()
                .is_none_or(BotVoiceProfile::validate)
    }
}

/// Per-slot availability state within an ordered [`FallbackChain`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FallbackSlotHealth {
    Ready,
    CoolingDown { until_ms: SafeU64 },
    AuthExpired,
    Disabled,
}

/// Ordered candidate execution slot inside a [`FallbackChain`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct FallbackSlot {
    pub backend_id: BackendId,
    pub model_id: String,
    pub effort: Option<String>,
    pub permission_profile: Option<String>,
    pub health: FallbackSlotHealth,
}

/// Ordered `1..N` candidate execution chain with automatic failover metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct FallbackChain {
    pub chain_id: FallbackChainId,
    pub name: String,
    pub shared: bool,
    pub slots: Vec<FallbackSlot>,
    pub updated_at_ms: SafeU64,
}

/// Editable persona and instruction specification owned by a [`Bot`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Soul {
    pub markdown: String,
    pub soul_rev: SafeU64,
    pub estimated_tokens: u32,
    pub updated_at_ms: SafeU64,
}

/// Coarse declarative tool permission profile attached to a [`Bot`].
///
/// Pure configuration metadata; runtime authorization is minted exclusively by `hex-daemon::auth`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolPermissionProfile {
    ReadOnly,
    StandardWorkspace,
    Custom {
        allow_write: bool,
        allow_shell: bool,
        allow_browser: bool,
        allow_cua: bool,
    },
}

/// Target capability mounted onto a single [`Bot`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CapabilityOverrideTarget {
    Skill {
        skill_name: String,
    },
    Connector {
        connector_id: ConnectorId,
    },
    McpServer {
        server_id: McpServerId,
    },
    McpTool {
        server_id: McpServerId,
        tool_name: String,
    },
}

/// Tri-state Bot capability inheritance override (`Inherit | ForceEnable | ForceDisable`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityOverrideMode {
    Inherit,
    ForceEnable,
    ForceDisable,
}

/// Per-Bot override entry controlling a single Skill, Connector, MCP Server, or MCP Tool.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct CapabilityOverride {
    pub target: CapabilityOverrideTarget,
    pub mode: CapabilityOverrideMode,
}

/// Cadence schedule for a Bot's read-only Look-Around patrol.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum LookAroundCadence {
    #[default]
    Manual,
    Every30Minutes,
    Every2Hours,
    Daily,
}

/// Read-only Look-Around patrol configuration attached to a [`Bot`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LookAroundConfig {
    pub enabled: bool,
    pub cadence: LookAroundCadence,
    pub focus_prompt: String,
    pub quiet_hours_utc: Option<String>,
    pub max_suggestions_per_run: u16,
    pub last_run_at_ms: Option<SafeU64>,
}

/// Target entity owning a persisted custom or AI-generated avatar (D31/D39).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AvatarTarget {
    Bot { bot_id: BotId },
    Group { group_id: GroupId },
}

/// Normalized square crop region (`x`, `y`, `size` in `[0.0, 1.0]`) applied during avatar upload.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct AvatarCrop {
    pub x: f32,
    pub y: f32,
    pub size: f32,
}

/// Content-addressed avatar metadata attached to a [`Bot`] or [`Group`].
///
/// Binary avatar bytes remain on disk and are retrieved on demand in `<= MAX_MEDIA_CHUNK_BYTES`
/// slices via `QueryRequest::ReadAvatar`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct AvatarSpec {
    pub hash: Sha256Hex,
    pub mime_type: String,
    pub updated_at_ms: SafeU64,
}

/// Collaborative agent entity with hot-editable [`Soul`] and ordered [`FallbackChain`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Bot {
    pub bot_id: BotId,
    pub display_name: String,
    pub color_token: String,
    pub soul: Soul,
    pub fallback_chain_id: FallbackChainId,
    pub tool_permissions: ToolPermissionProfile,
    pub created_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
    #[serde(default)]
    pub default_workspace_id: Option<WorkspaceScopeId>,
    #[serde(default)]
    pub capability_overrides: Vec<CapabilityOverride>,
    #[serde(default)]
    pub estimated_mcp_context_tokens: u32,
    #[serde(default)]
    pub look_around: LookAroundConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<AvatarSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<PersonaOverlay>,
}

/// Group message routing mode aligned with View 2's three options.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupRoutingMode {
    SmartRoute { max_active_bots: u8 },
    MentionOnly,
    LeadBot { lead_bot_id: BotId },
}

/// Deterministic loop-prevention and routing policy for a [`Group`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct GroupPolicy {
    pub routing_mode: GroupRoutingMode,
    /// Hard upper bound on bot-to-bot mention hops per user wave (default 3).
    pub max_bot_hops: u8,
}

/// Multi-bot free-form collaboration container.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Group {
    pub group_id: GroupId,
    pub display_name: String,
    pub color_token: String,
    pub member_bot_ids: Vec<BotId>,
    pub policy: GroupPolicy,
    pub created_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<AvatarSpec>,
}

/// Target shape for View 2 AI one-sentence Describe-to-Assemble (`mod+G`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ComposeDraftKind {
    Bot,
    Group,
}

/// Input payload initiating an AI-generated [`AssemblyDraft`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ComposeDraftRequest {
    pub prompt: String,
    pub preferred_kind: Option<ComposeDraftKind>,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub preferred_backend_id: Option<BackendId>,
}

/// Editable draft specification for a proposed [`Bot`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BotDraft {
    pub temp_id: String,
    pub display_name: String,
    pub color_token: String,
    pub soul_markdown: String,
    pub recommended_slots: Vec<FallbackSlot>,
    pub tool_permissions: ToolPermissionProfile,
}

/// Editable draft specification for a proposed [`Group`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GroupDraft {
    pub display_name: String,
    pub color_token: String,
    pub policy: GroupPolicy,
    pub member_temp_ids: Vec<String>,
}

/// Streamable, locally editable assembly draft awaiting explicit 1-click user confirmation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AssemblyDraft {
    pub draft_id: DraftId,
    pub kind: ComposeDraftKind,
    pub bots: Vec<BotDraft>,
    pub group: Option<GroupDraft>,
    pub rationale: String,
    pub ready_backend_count: u32,
    pub complete: bool,
}

/// Streaming events emitted while generating an [`AssemblyDraft`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComposeDraftStreamEvent {
    DraftDelta {
        draft_id: DraftId,
        seq: SafeU64,
        partial: AssemblyDraft,
    },
    DraftReady {
        draft_id: DraftId,
        seq: SafeU64,
        draft: AssemblyDraft,
    },
    DraftFailed {
        draft_id: DraftId,
        seq: SafeU64,
        error: ProtocolError,
    },
}

/// Explicit 1-click confirmation persisting an edited [`AssemblyDraft`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ConfirmDraftRequest {
    pub draft_id: DraftId,
    pub edited_draft: AssemblyDraft,
    pub start_session: bool,
}

/// AI polish mode for View 2's Soul Markdown editor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SoulPolishMode {
    Clarify,
    Condense,
    CustomInstruction { instruction: String },
}

/// Non-destructive diff preview returned by AI Soul polish.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SoulPolishResult {
    pub bot_id: BotId,
    pub base_soul_rev: SafeU64,
    pub proposed_markdown: String,
    pub diff_preview: String,
    pub estimated_tokens_before: u32,
    pub estimated_tokens_after: u32,
}

/// Dual-layer memory scope strictly ordered as:
/// `Workspace > GroupConvention > BotExperience > UserPreference`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MemoryScope {
    Workspace { scope_id: WorkspaceScopeId },
    GroupConvention { group_id: GroupId },
    BotExperience { bot_id: BotId },
    UserPreference,
}

/// Classification of a durable memory entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Pitfall,
    Convention,
    Recipe,
    Preference,
}

/// Provenance origin of a [`MemoryEntry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MemorySource {
    Manual,
    AutoDistilled,
}

/// Inspectable, editable, pinnable dual-layer memory entry with 5s tombstone undo support.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct MemoryEntry {
    pub memory_id: MemoryId,
    pub scope: MemoryScope,
    pub kind: MemoryKind,
    pub source: MemorySource,
    pub content: String,
    pub provenance: Option<String>,
    pub confidence: f32,
    pub pinned: bool,
    pub supersedes: Option<MemoryId>,
    pub tombstoned_at_ms: Option<SafeU64>,
    pub undo_deadline_ms: Option<SafeU64>,
    pub created_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
    /// Optional originating turn identifier for atomic rollback on `RevertTurnCheckpoint` (`P0-7`, `INV-ADE-23`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_turn_id: Option<TurnId>,
}

/// Result of tombstoning a memory entry with its 5-second undo window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DeleteMemoryResult {
    pub memory_id: MemoryId,
    pub tombstoned_at_ms: SafeU64,
    pub undo_window_ms: SafeU64,
}
