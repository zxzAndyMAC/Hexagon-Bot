//! Demo v3.8 Wave 1B (`item:692`) Session × ContextEpoch lossless in-place session rotation DTOs.
//!
//! Strictly additive under `PROTOCOL_VERSION = 1`:
//! - All additive fields carry `#[serde(default)]` for backward compatibility.
//! - D15 safe integer bounds (`SafeU64`) and `UuidV7` / `Sha256Hex` nominal identifiers.
//! - Zero bare `epoch` field names; always `context_epoch_id` (`UuidV7`) and `epoch_no` (`u32 >= 1`).

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{BotId, SafeU64, SessionId, Sha256Hex, UuidV7};

/// Default compaction count that triggers a rotation reminder (`1..=20`, §1.6).
pub const DEFAULT_EPOCH_COMPACTION_LIMIT: u32 = 3;
/// Minimum permitted `EpochRotationPolicy::compaction_limit`.
pub const MIN_EPOCH_COMPACTION_LIMIT: u32 = 1;
/// Maximum permitted `EpochRotationPolicy::compaction_limit`.
pub const MAX_EPOCH_COMPACTION_LIMIT: u32 = 20;
/// Legacy usage percentage reference constant (`50..=90`; factory default is `None` per §1.6).
pub const DEFAULT_EPOCH_THRESHOLD_PCT: u8 = 70;
/// Minimum permitted `EpochRotationPolicy::threshold_pct`.
pub const MIN_EPOCH_THRESHOLD_PCT: u8 = 50;
/// Maximum permitted `EpochRotationPolicy::threshold_pct`.
pub const MAX_EPOCH_THRESHOLD_PCT: u8 = 90;
/// Maximum permitted `EpochRotationPolicy::turn_limit`.
pub const MAX_EPOCH_TURN_LIMIT: u16 = 500;
/// Maximum number of bots accepted in `EpochRotationScope::SelectedBots`.
pub const MAX_EPOCH_SELECTED_BOTS: usize = 32;
/// Maximum UTF-8 byte length permitted for `focus_hint`.
pub const MAX_EPOCH_FOCUS_HINT_BYTES: usize = 1_024;
/// Maximum UTF-8 byte length permitted for `carry_over_prompt`.
pub const MAX_EPOCH_CARRY_OVER_PROMPT_BYTES: usize = 16_384;
/// Maximum UTF-8 byte length permitted for `EpochManageAction::Rename::title`.
pub const MAX_EPOCH_TITLE_BYTES: usize = 128;
/// Maximum UTF-8 byte length permitted for suggestion / status `reason` strings.
pub const MAX_EPOCH_REASON_BYTES: usize = 512;
/// Maximum UTF-8 byte length permitted for individual `EpochCapsuleDigest` text fields.
pub const MAX_EPOCH_CAPSULE_FIELD_BYTES: usize = 4_096;
/// Maximum list items permitted per array in `EpochCapsuleDigest`.
pub const MAX_EPOCH_CAPSULE_LIST_ITEMS: usize = 64;
/// Maximum redacted receipts permitted in `EpochCapsuleDigest::receipts`.
pub const MAX_EPOCH_CAPSULE_RECEIPTS: usize = 32;
/// Maximum serialized byte size of a single `EpochCapsuleDigest` payload (`24 KiB`).
pub const MAX_EPOCH_CAPSULE_DIGEST_BYTES: usize = 24_576;
/// Maximum basis points for `RotationConfirmSuggested::confidence_bps` (`10_000` = `100.00%`).
pub const MAX_EPOCH_CONFIDENCE_BPS: u16 = 10_000;
/// Maximum serialized byte size of any single v3.8 session-rotation response (`48 KiB`).
pub const MAX_EPOCH_RESPONSE_PAYLOAD_BYTES: usize = 49_152;
/// Maximum serialized byte size of a `TimelineEntry` carrying `ContextEpochDivider` (`32 KiB`).
pub const MAX_EPOCH_DIVIDER_ENTRY_BYTES: usize = 32_768;

/// Inheritance strategy applied when starting a new context epoch in place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum EpochInheritMode {
    #[default]
    HandoffCapsule,
    MemoryOnly,
    CleanSlate,
}

/// Target member scope for a context epoch rotation within a canonical room.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EpochRotationScope {
    SingleBot { bot_id: BotId },
    SelectedBots { bot_ids: Vec<BotId> },
    WholeRoom,
}

/// Origin that initiated a context epoch rotation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum EpochTriggerSource {
    #[default]
    ManualUi,
    SlashCommand,
    NaturalLanguageRouter,
    AgentTool,
    AutoPolicy,
}

/// Reversibility state of a committed `ContextEpochDivider` timeline entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum EpochUndoState {
    #[default]
    Available,
    Reverted,
    UnavailableHasNewMessages,
}

/// Provenance describing how a rotation handoff capsule was produced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CapsuleGenerationSource {
    SpeculativeReuse,
    SemanticAi,
    #[default]
    OfflineDeterministic,
}

/// Automated response behavior when a rotation policy lever fires.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum EpochPolicyAction {
    #[default]
    Remind,
    AutoRotate,
    ManualOnly,
}

/// Persisted lifecycle status of a `bot_context_epochs` segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ContextEpochStatus {
    #[default]
    Active,
    Sealed,
    Reverted,
}

/// Four-lever context epoch rotation policy (persisted globally and optionally per room).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct EpochRotationPolicy {
    /// Optional compaction-count trigger (`1..=20`, factory default `Some(3)` per §1.6).
    /// Intentionally always serialized so explicit `None` round-trips cleanly without bouncing back.
    #[serde(default = "default_compaction_limit")]
    pub compaction_limit: Option<u32>,
    /// Optional usage-percentage trigger (`50..=90`, factory default `None` per §1.6).
    /// Intentionally always serialized so explicit `None` round-trips cleanly against `#[serde(default)]`.
    #[serde(default)]
    pub threshold_pct: Option<u8>,
    /// Optional turn-count trigger (e.g., `None` | `20` | `30` | `50`; contract `1..=500`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_limit: Option<u16>,
    /// Suggest rotation at plan completion or after KV cache idle expiry (`default: true`).
    pub milestone_remind: bool,
    /// Action taken when a lever fires (`default: Remind`).
    pub action: EpochPolicyAction,
    /// Default inheritance mode used by policy-initiated rotations (`default: HandoffCapsule`).
    pub default_inherit_mode: EpochInheritMode,
}

impl Default for EpochRotationPolicy {
    fn default() -> Self {
        Self {
            compaction_limit: Some(DEFAULT_EPOCH_COMPACTION_LIMIT),
            threshold_pct: None,
            turn_limit: None,
            milestone_remind: true,
            action: EpochPolicyAction::Remind,
            default_inherit_mode: EpochInheritMode::HandoffCapsule,
        }
    }
}

impl EpochRotationPolicy {
    /// Validates wire bounds (`compaction_limit` in `1..=20`, `threshold_pct` in `50..=90`, `turn_limit` in `1..=500`).
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        let compaction_ok = match self.compaction_limit {
            Some(limit) => {
                limit >= MIN_EPOCH_COMPACTION_LIMIT && limit <= MAX_EPOCH_COMPACTION_LIMIT
            }
            None => true,
        };
        let threshold_ok = match self.threshold_pct {
            Some(pct) => pct >= MIN_EPOCH_THRESHOLD_PCT && pct <= MAX_EPOCH_THRESHOLD_PCT,
            None => true,
        };
        let turn_ok = match self.turn_limit {
            Some(limit) => limit >= 1 && limit <= MAX_EPOCH_TURN_LIMIT,
            None => true,
        };
        compaction_ok && threshold_ok && turn_ok
    }
}

/// Management operation targeted at an individual context epoch or room reminder.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EpochManageAction {
    Rename { title: String },
    SetArchivedInUi { archived: bool },
    SnoozeReminder,
}

/// Compact redacted tool/file execution receipt embedded inside [`EpochCapsuleDigest`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct EpochCapsuleReceipt {
    pub tool_name: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affected_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<Sha256Hex>,
}

/// Redacted 6-field semantic digest plus compact receipts carried across context epochs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct EpochCapsuleDigest {
    pub goal: String,
    pub approved_plan_ref: String,
    pub architecture_decisions: Vec<String>,
    pub touched_files: Vec<String>,
    pub verified_tests: Vec<String>,
    pub open_issues: Vec<String>,
    pub receipts: Vec<EpochCapsuleReceipt>,
}

/// Full inspectable & editable handoff capsule attached to a context epoch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct EpochCapsuleView {
    pub capsule_id: UuidV7,
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub context_epoch_id: UuidV7,
    #[serde(default)]
    pub source_through_seq: SafeU64,
    #[serde(default)]
    pub generation_source: CapsuleGenerationSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_hint: Option<String>,
    #[serde(default)]
    pub digest: EpochCapsuleDigest,
    pub capsule_sha256: Sha256Hex,
    #[serde(default)]
    pub user_edited: bool,
    #[serde(default)]
    pub revision: SafeU64,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}

/// Summary of one bot-scoped context epoch segment within a canonical session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BotContextEpochSummary {
    pub context_epoch_id: UuidV7,
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub epoch_no: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_id: Option<UuidV7>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_context_epoch_id: Option<UuidV7>,
    #[serde(default)]
    pub boundary_seq: SafeU64,
    #[serde(default)]
    pub inherit_mode: EpochInheritMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capsule_id: Option<UuidV7>,
    #[serde(default = "default_true")]
    pub inject_memory: bool,
    #[serde(default)]
    pub status: ContextEpochStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub archived_in_ui: bool,
    #[serde(default)]
    pub created_at_ms: SafeU64,
    #[serde(default)]
    pub compaction_count: u32,
}

/// Per-member context occupancy snapshot scoped to the member's active context epoch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BotContextUsageEntry {
    pub bot_id: BotId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_epoch_id: Option<UuidV7>,
    pub epoch_no: u32,
    #[serde(default)]
    pub used_tokens: SafeU64,
    #[serde(default)]
    pub window_tokens: SafeU64,
    #[serde(default)]
    pub used_pct: u8,
    #[serde(default)]
    pub turns_in_context_epoch: u32,
    #[serde(default)]
    pub measurement_source: String,
    #[serde(default)]
    pub compaction_count: u32,
}

const fn default_true() -> bool {
    true
}

const fn default_compaction_limit() -> Option<u32> {
    Some(DEFAULT_EPOCH_COMPACTION_LIMIT)
}
