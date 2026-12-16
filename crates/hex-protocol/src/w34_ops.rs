//! Wave 3.4A additive operational contracts (`PROTOCOL_VERSION = 1`).
//!
//! Covers hot-upgrade discovery/progress/UI resume, storage & memory telemetry/cleanup,
//! unified redacted audit logs, zero-secret config backup/import, read-only external
//! ecosystem import, and custom slash commands / prompt templates.
//!
//! Security & privacy invariants:
//! - Non-authoritative DTOs only: zero plaintext API keys, OAuth tokens, raw filesystem paths,
//!   or URL credentials ever cross the wire.
//! - D15 safe integer strategy: all 64-bit counters/timestamps/sizes wrap [`SafeU64`].
//! - D41 hard rule: zero in-app network settings or redirect knobs.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::harness_mcp::AutonomyTier;
use crate::primitives::{SafeU64, SessionId, Sha256Hex};
use crate::upgrade_recovery::UpgradeStatusSnapshot;
use crate::workspace_ops::NeedsYouSeverity;

/// Maximum open session tab identifiers carried in [`UiResumeState`] (`32`).
pub const MAX_UI_RESUME_OPEN_SESSIONS: usize = 32;

/// Maximum serialized UTF-8 JSON byte size permitted for [`UiResumeState`] (`8 KiB`).
pub const MAX_UI_RESUME_STATE_BYTES: usize = 8 * 1024;

/// Maximum UTF-8 byte length permitted for [`AuditLogEntry::title`] (`128 B`).
pub const MAX_AUDIT_LOG_TITLE_BYTES: usize = 128;

/// Maximum UTF-8 byte length permitted for [`AuditLogEntry::detail`] (`384 B`).
pub const MAX_AUDIT_LOG_DETAIL_BYTES: usize = 384;

/// Maximum page size (`limit`) permitted for `QueryRequest::QueryAuditLog` (`100`).
pub const MAX_AUDIT_LOG_PAGE_LIMIT: u16 = 100;

/// Maximum serialized byte budget for `QueryResponse::AuditLogPage` entries (`48 KiB`).
pub const MAX_AUDIT_LOG_PAGE_BYTES: usize = 48 * 1024;

/// Maximum UTF-8 byte length permitted for [`ConfigBackupExport::payload_json`] (`44 KiB`),
/// keeping full wire frames safely under `56 KiB` (`< 64 KiB` UDS frame limit).
pub const MAX_CONFIG_BACKUP_PAYLOAD_BYTES: usize = 44 * 1024;

/// Maximum UTF-8 byte length permitted for `CommandResponse::SlashCommandExpanded::expanded_prompt` (`24 KiB`).
pub const MAX_SLASH_COMMAND_EXPANDED_BYTES: usize = 24 * 1024;

/// Maximum item IDs selected in a single `CommandRequest::ApplyEcosystemImport` (`128`).
pub const MAX_ECOSYSTEM_SELECTED_ITEMS: usize = 128;

/// Maximum cleanup targets submitted in a single `CommandRequest::CleanStorage` (`16`).
pub const MAX_STORAGE_CLEANUP_TARGETS: usize = 16;

/// App hot-upgrade availability metadata returned by `QueryRequest::CheckAppUpdate`.
///
/// Never exposes local staging paths or raw download URL credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AppUpdateAvailability {
    pub current_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    pub update_available: bool,
    #[serde(default)]
    pub release_notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at_ms: Option<SafeU64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_bytes: Option<SafeU64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_sha256: Option<Sha256Hex>,
    pub min_protocol_version: u32,
    pub channel: String,
    #[serde(default)]
    pub blocked_rolled_back: bool,
    pub checked_at_ms: SafeU64,
}

/// Coalesced hot-upgrade download/verification progress emitted on `StreamTopic::AppUpdate`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AppUpdateProgressEvent {
    pub status: UpgradeStatusSnapshot,
    pub downloaded_bytes: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<SafeU64>,
    pub timestamp_ms: SafeU64,
}

/// Persisted UI tab/split layout restored automatically after a hot-upgrade restart.
///
/// Bounded to `open_session_ids.len() <= 32` and serialized size `<= 8 KiB`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UiResumeState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_session_id: Option<SessionId>,
    #[serde(default)]
    pub open_session_ids: Vec<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_session_id: Option<SessionId>,
    pub updated_at_ms: SafeU64,
}

/// Managed storage bucket under `~/.hexagon/v2/` (never exposes user workspace paths).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum StorageBucketKind {
    Database,
    Spool,
    Checkpoints,
    DebugLogs,
    Assets,
    Snapshots,
}

/// Disk footprint and reclaimable bytes for a single [`StorageBucketKind`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct StorageBucketUsage {
    pub kind: StorageBucketKind,
    pub bytes: SafeU64,
    pub file_count: u32,
    pub reclaimable_bytes: SafeU64,
}

/// Whitelisted safe cleanup operations accepted by `CommandRequest::CleanStorage`.
///
/// Never deletes `main.sqlite*`, `telemetry.sqlite*`, immutable audit/spend ledgers,
/// active upgrade snapshots, or any user workspace files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum StorageCleanupTarget {
    SpoolCache,
    OldSnapshots,
    DebugLogs,
    OrphanAssets,
    StaleCheckpoints,
    IncrementalVacuum,
}

/// On-demand storage footprint and live daemon RSS snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct StorageSummary {
    pub total_bytes: SafeU64,
    pub reclaimable_bytes: SafeU64,
    pub daemon_rss_bytes: SafeU64,
    pub buckets: Vec<StorageBucketUsage>,
    pub collected_at_ms: SafeU64,
}

/// Category discriminator for unified redacted audit log entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AuditEventCategory {
    GuardianReview,
    ToolApproval,
    RecoveryDecision,
    SecuritySettings,
    ConfigImport,
    EcosystemImport,
    StorageCleanup,
    AppUpgrade,
}

/// Optional filter criteria passed to `QueryRequest::QueryAuditLog`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AuditLogFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<AuditEventCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
}

/// Single redacted audit log entry (`title <= 128 B`, `detail <= 384 B`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AuditLogEntry {
    pub entry_id: String,
    pub category: AuditEventCategory,
    pub severity: NeedsYouSeverity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    pub title: String,
    pub detail: String,
    pub outcome: String,
    pub created_at_ms: SafeU64,
}

/// Zero-secret configuration backup snapshot (`payload_json <= 44 KiB`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ConfigBackupExport {
    pub schema_version: u32,
    pub exported_at_ms: SafeU64,
    pub checksum_sha256: Sha256Hex,
    pub redacted: bool,
    pub secret_fields_omitted: bool,
    pub payload_json: String,
}

/// Application strategy when restoring a zero-secret configuration backup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ConfigImportMode {
    Merge,
    ReplaceSettings,
}

/// Dry-run diff preview returned by `QueryRequest::PreviewConfigBackupImport`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ConfigImportPreview {
    pub valid: bool,
    pub settings_changes: u32,
    pub bots_added: u32,
    pub groups_added: u32,
    pub chains_added: u32,
    pub services_added: u32,
    pub requires_host_approval: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// External tool ecosystem scanned read-only by `QueryRequest::ScanEcosystemConfigs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum EcosystemSourceKind {
    ClaudeCode,
    Codex,
    Cursor,
    WorkspaceLocal,
}

/// Kind of declarative configuration discovered in an external ecosystem.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum EcosystemItemKind {
    McpServer,
    Skill,
    RuleFile,
    SlashCommand,
}

/// Conflict state relative to Hexagon's current persisted configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum EcosystemDiffStatus {
    New,
    Conflict,
    AlreadyExists,
}

/// Redacted preview item discovered from an external ecosystem.
///
/// Security boundary: NEVER carries raw filesystem paths or plaintext secret values;
/// stripped environment/header secret names appear only in `redacted_secret_keys`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct EcosystemImportItem {
    pub item_id: String,
    pub source: EcosystemSourceKind,
    pub kind: EcosystemItemKind,
    pub name: String,
    pub diff_status: EcosystemDiffStatus,
    #[serde(default)]
    pub redacted_secret_keys: Vec<String>,
    pub summary: String,
}

/// Origin scope of a discoverable Composer slash command / prompt template.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SlashCommandSource {
    Builtin,
    GlobalCommand,
    WorkspaceCommand,
    Skill,
}

/// Metadata entry returned by `QueryRequest::ListSlashCommands`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SlashCommandEntry {
    pub command: String,
    pub source: SlashCommandSource,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    pub content_digest: Sha256Hex,
    pub min_autonomy: AutonomyTier,
}
