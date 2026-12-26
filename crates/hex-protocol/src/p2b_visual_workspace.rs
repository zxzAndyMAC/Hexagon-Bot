//! ADE-CORE-P2 Wave P2-B wire DTOs: pure-CDP visual annotation bundles, dual-channel brush
//! annotations, 20Hz sparse cursor traces, Worktree pool, safe clone, multi-repo `WorkspaceSet`,
//! unified thread index rows, and zero-jargon allowlisted Doctor checks.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::cua_browser::{ContentTrust, CssDiffPatch, PickedElement};
use crate::primitives::{BackendId, SafeU64, SessionId, Sha256Hex, UuidV7, WorkspaceScopeId, WorktreeId};
use crate::session::WorkspaceScope;

pub const MAX_MULTI_SELECTED_ELEMENTS: u8 = 8;
pub const MAX_BRUSH_STROKES: usize = 64;
pub const MAX_BRUSH_POINTS_PER_STROKE: usize = 256;
pub const MAX_BRUSH_COORD_PERMILLE: u16 = 1_000;
pub const MAX_CURSOR_TRACE_SAMPLES: usize = 200;
pub const MIN_SEMANTIC_KEYFRAMES: usize = 3;
pub const MAX_SEMANTIC_KEYFRAMES: usize = 6;
pub const MAX_CURSOR_TRACE_DURATION_MS: u32 = 10_000;
pub const MIN_WORKTREE_POOL_SLOTS: u8 = 2;
pub const MAX_WORKTREE_POOL_SLOTS: u8 = 3;
pub const MAX_LINKED_WORKSPACE_ROOTS: usize = 8;
pub const MAX_UNIFIED_THREADS_LIMIT: u32 = 100;
pub const MAX_CSS_MUTATIONS_PER_REQUEST: usize = 32;
pub const MAX_DOCTOR_CHECKS: usize = 16;

const fn default_requires_human_confirmation() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrushStrokeKind {
    Freehand,
    Rectangle,
    Arrow,
    Text { label: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct BrushPoint {
    pub x_permille: u16,
    pub y_permille: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BrushStroke {
    pub kind: BrushStrokeKind,
    #[serde(default)]
    pub points: Vec<BrushPoint>,
    #[serde(default)]
    pub anchored_element_indices: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BrushAnnotationLayer {
    #[serde(default)]
    pub trust: ContentTrust,
    pub document_epoch: SafeU64,
    pub screenshot_ref: Sha256Hex,
    #[serde(default)]
    pub strokes: Vec<BrushStroke>,
    #[serde(default = "default_requires_human_confirmation")]
    pub requires_human_confirmation: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CursorSampleKind {
    Move,
    Click,
    Hover,
    Scroll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct CursorSample {
    pub t_ms: u32,
    pub x_permille: u16,
    pub y_permille: u16,
    pub kind: CursorSampleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref_idx: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SemanticKeyframeReason {
    Click,
    ConsoleError,
    NetworkError,
    DomChange,
    RouteChange,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SemanticKeyframe {
    pub t_ms: u32,
    pub reason: SemanticKeyframeReason,
    pub asset_ref: Sha256Hex,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SparseCursorTrace {
    #[serde(default)]
    pub trust: ContentTrust,
    pub document_epoch: SafeU64,
    #[serde(default)]
    pub samples: Vec<CursorSample>,
    #[serde(default)]
    pub keyframes: Vec<SemanticKeyframe>,
    #[serde(default = "default_requires_human_confirmation")]
    pub requires_human_confirmation: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct MultiElementAnnotationBundle {
    #[serde(default)]
    pub trust: ContentTrust,
    pub document_epoch: SafeU64,
    #[serde(default)]
    pub elements: Vec<PickedElement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub css_diffs: Option<CssDiffPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brush: Option<BrushAnnotationLayer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_trace: Option<SparseCursorTrace>,
    #[serde(default = "default_requires_human_confirmation")]
    pub requires_human_confirmation: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum WorktreePoolSlotState {
    #[default]
    StandbyWarm,
    Leased,
    Releasing,
    Quarantined,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorktreePoolSlotView {
    pub slot_id: String,
    pub workspace_scope_id: WorkspaceScopeId,
    #[serde(default)]
    pub state: WorktreePoolSlotState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leased_worktree_id: Option<WorktreeId>,
    #[serde(default)]
    pub cow_seeded: bool,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CloneProgressStage {
    #[default]
    Starting,
    CountingObjects,
    CompressingObjects,
    ReceivingObjects,
    ResolvingDeltas,
    CheckingOut,
    Completed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CloneProgressEvent {
    pub clone_id: UuidV7,
    #[serde(default)]
    pub stage: CloneProgressStage,
    #[serde(default)]
    pub percent: u8,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceScope>,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LinkedWorkspaceRoot {
    pub alias: String,
    pub workspace_scope_id: WorkspaceScopeId,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorkspaceSetView {
    pub set_id: UuidV7,
    pub display_name: String,
    pub primary_scope_id: WorkspaceScopeId,
    #[serde(default)]
    pub linked_roots: Vec<LinkedWorkspaceRoot>,
    #[serde(default)]
    pub created_at_ms: SafeU64,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ThreadStatusFacet {
    Running,
    NeedsYou,
    VerifyAlert,
    Failed,
    Idle,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UnifiedThreadRow {
    pub session_id: SessionId,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    #[serde(default)]
    pub workspace_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_id: Option<BackendId>,
    pub status_facet: ThreadStatusFacet,
    #[serde(default)]
    pub has_needs_you: bool,
    #[serde(default)]
    pub has_verify_alert: bool,
    #[serde(default)]
    pub active_epoch_no: u32,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum DoctorDomain {
    RuntimeAndSandbox,
    GitSshAuth,
    CliAcpEngines,
    KeychainAndSecrets,
    DiskAndBuildCache,
    NetworkConnectivity,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum DoctorSeverity {
    #[default]
    Ok,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AllowlistedFixId {
    PruneDiagCache,
    RefreshProbeCache,
    OpenKeychainAccessGuide,
    ReinitWorktreePoolSlot,
    ResetStaleSocket,
    OpenCliLoginEscapeHatch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DoctorCheckItem {
    pub check_id: String,
    pub domain: DoctorDomain,
    #[serde(default)]
    pub severity: DoctorSeverity,
    pub plain_cause_i18n_key: String,
    pub impact_i18n_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_fix_id: Option<AllowlistedFixId>,
    #[serde(default)]
    pub detail_redacted: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DoctorReport {
    #[serde(default)]
    pub checks: Vec<DoctorCheckItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_guidance_markdown: Option<String>,
    #[serde(default)]
    pub generated_at_ms: SafeU64,
}
