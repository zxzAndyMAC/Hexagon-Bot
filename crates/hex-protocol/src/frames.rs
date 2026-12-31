//! Top-level three-channel (`Query / Command / Stream`) versioned wire frames.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::ade_p0::{GitRemoteInfo, ManagedPortSummary, ManagedProcessId, ManagedProcessSummary};
use crate::backend_telemetry::{
    AgentBackendStatus, BackendKind, BackendUpdateInfo, BackendUpdatePlan,
    BackendUpdateProgressEvent, BotAgentOptionsSnapshot, DebugLogStatus, GuideAction, GuideResult,
    HandoffCapsule, KeepAwakeMode, KeepAwakeState, QuotaWindow, ResolvedModelSelection,
    UsageAttributionDimension, UsageExportFormat, UsageExportPayload, UsageMicroCardTick,
    UsageReport, UsageWindow,
};
use crate::bot_group::{
    AvatarCrop, AvatarSpec, AvatarTarget, Bot, CapabilityOverride, ComposeDraftRequest,
    ComposeDraftStreamEvent, ConfirmDraftRequest, DeleteMemoryResult, FallbackChain, FallbackSlot,
    Group, GroupPolicy, LookAroundConfig, MemoryEntry, MemoryKind, MemoryScope, PersonaOverlay,
    Soul, SoulPolishMode, SoulPolishResult, ToolPermissionProfile,
};
use crate::cua_browser::{
    BrowserAnnotationDraft, BrowserDiagnosticsSnapshot, BrowserFrameSummary, BrowserInputAction,
    BrowserNavigationAction, BrowserSessionLifecycleState, BrowserStatusEvent, BrowserViewport,
    CssDiffPatch, CssRevertTarget, CssStyleMutation, CuaControlAction, CuaEmergencyStopAck,
    CuaGlobalSnapshot, CuaRunSnapshot, FrameId, ImagePoint, PickedElement,
};
use crate::group_tasks::{
    GroupTask, GroupTaskChangedEvent, GroupTaskComment, GroupTaskPriority, GroupTaskStatus,
};
use crate::harness_mcp::{
    LifecycleHookSpecSummary, McpServerControlAction, McpServerSummary, McpServerTransportSpec,
    SecretRefDescriptor, SkillBindingSummary, SkillManifestSummary, SkillScope,
    SlashCommandSummary,
};
use crate::model_services::{
    CredentialEnrollmentChallenge, ModelRoute, PreparedServiceDraft, ProviderPresetView,
    ServiceChangedEvent, ServiceDraftInput, ServiceModelPage, ServiceProbeResult, ServiceTestMode,
    ServiceView,
};
use crate::p1_collab_resilience::{
    AskWizardDraftAnswer, AskWizardView, QuestionBubbleView, WizardContextRef,
};
use crate::p1_d61_cli_interop::{
    CliAdapterManifest, CliInteropLeaseView, CliInteropReconcileSummary,
};
use crate::p1_mcp_hooks::{
    HookWorkspaceApproval, McpOAuthStartResult, McpServerConfig, McpServerDraftInput,
    McpWorkspaceApproval, UserHookDraftSynthesisResult, UserToolHookSpec,
};
use crate::p2a_code_intel::{
    LspHostStatus, LspHoverResult, LspLocation, LspPosition, RepoMapSnapshot,
    ShadowPrecompactStatus, VerifyPulseEnvelope,
};
use crate::p2b_visual_workspace::{
    AllowlistedFixId, DoctorReport, LinkedWorkspaceRoot, MultiElementAnnotationBundle,
    ThreadStatusFacet, UnifiedThreadRow, WorkspaceSetView, WorktreePoolSlotView,
};
use crate::p2c_accounts_drafts::{
    AccountProfileInput, AccountProfileView, AccountSwitchPreview, DraftConflict,
    SecretProviderStatusEntry,
};
use crate::primitives::{
    ActionId, ApprovalReceiptId, AttachmentToken, BackendId, BackendUpdatePlanId, BotId, CommandId,
    ConnectorId, CredentialHandleId, CredentialReceiptId, CuaRunId, DraftId, ExecutionHostId,
    FallbackChainId, GroupId, GroupTaskCommentId, GroupTaskId, HookPlanId, LookAroundSuggestionId,
    McpServerId, MemoryId, NeedsYouEntryId, ProcessCleanupStatus, ProjectId, ProposedPlanId,
    ProtocolError, ProtocolVersionInfo, PtySessionId, RequestId, SafeU64, ServiceDraftId,
    ServiceId, SessionId, Sha256Hex, SubscriptionId, ToolApprovalId, TurnId, UuidV7,
    WorkspaceScopeId, WorktreeId,
};
use crate::pty_terminal::{PtyDimensions, PtyInputLane, PtySessionSummary, PtyStreamEvent};
use crate::scm_github::{
    GitHubQueryKind, GitHubSummaryPage, HookApprovalRequestSummary, HookExecutionOutcome,
    HookFileIdentity, ScmAccountScope, ScmHookActionKind, ScmRequestPriority,
    WorktreeReclaimOutcome, WorktreeReclaimStage, WorktreeSummary,
};
use crate::search_policy::{HistorySearchHit, WorkspaceContextPolicySnapshot};
use crate::session::{
    CanonicalSessionSnapshot, ContextUsage, DiffAnnotationRef, DiffFileEntry, MessageAttachment,
    MidTurnSwitchPolicy, ProposedPlanCard, ReplyReference, ReplyTarget, SessionDraft,
    SessionPermissionMode, SessionSummary, SessionTarget, SteerDisposition, StreamDeltaEvent,
    ToolApprovalResolution, TurnDiffSnapshot, WorkspaceScope,
};
use crate::settings::{
    AppSettings, AppSettingsPatch, OptionalStringPatch, SpeechConfigPatch, SpeechConfigView,
};
use crate::upgrade_recovery::{
    RecoveryCheckpointSummary, RecoveryHumanDecision, RecoveryQueueSnapshot,
    UpgradeSnapshotPrecheckSummary, UpgradeStatusSnapshot,
};
use crate::v38_git_ide::{
    GitBranchEntry, GitBranchSwitchResult, GitCommitDraft, GitCommitEntry, GitStashEntry,
    GitStashOp, GitSyncOp, GitWorkingStatus, QuickOpenFileHit, TrashInspectResult,
    WorkspaceCodeMatch, WorkspaceDiagnosticsSnapshot, WorkspaceEntryKind,
};
use crate::v38_session_rotation::{
    BotContextEpochSummary, BotContextUsageEntry, EpochCapsuleDigest, EpochCapsuleView,
    EpochInheritMode, EpochManageAction, EpochRotationPolicy, EpochRotationScope,
    EpochTriggerSource,
};
use crate::w34_ops::{
    AppUpdateAvailability, AppUpdateProgressEvent, AuditLogEntry, AuditLogFilter,
    ConfigBackupExport, ConfigImportMode, ConfigImportPreview, EcosystemImportItem,
    SlashCommandEntry, StorageCleanupTarget, StorageSummary, UiResumeState,
};
use crate::w34b_ops::{ActiveRunEntry, SttEngineId, SttModelStatus, VoiceTranscriptionResult};
use crate::w35_hiring_voice::{
    CandidateRejectTag, DoubaoTtsResourceId, HiringCancelReason, HiringId, HiringSessionView,
    HiringStreamEvent, SpeechCredentialChallenge, SpeechCredentialProvider, SpeechRouteProbeResult,
    SpeechRouteTestKind,
};
use crate::workspace_ops::{
    ConnectorAuthPlan, ConnectorKind, ConnectorView, LookAroundSuggestion, NeedsYouDecision,
    NeedsYouEntry, NeedsYouResolutionReceipt, ProjectEntry, WorkspaceFileContent,
    WorkspaceFileEntry, WorkspaceFileWriteResult, WorkspaceUploadId,
};

/// Read-only `Query` channel requests across Views 1-4.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum QueryRequest {
    ProtocolInfo,
    ListBoundWorkspaces,
    ListSessions {
        search: Option<String>,
        limit: Option<u32>,
        #[serde(default)]
        include_archived: bool,
    },
    LoadSession {
        session_id: SessionId,
        since_seq: Option<SafeU64>,
        limit: Option<u32>,
    },
    ListBots,
    GetBot {
        bot_id: BotId,
    },
    ListGroups,
    GetGroup {
        group_id: GroupId,
    },
    ListFallbackChains,
    QueryMemories {
        scope: Option<MemoryScope>,
        search: Option<String>,
        include_tombstoned: bool,
    },
    ListBackends {
        kind_filter: Option<BackendKind>,
    },
    GetUsageReport {
        window: UsageWindow,
        dimension: UsageAttributionDimension,
    },
    ExportUsageReport {
        window: UsageWindow,
        format: UsageExportFormat,
    },
    GetCuaRun {
        session_id: SessionId,
    },
    CuaGlobalSnapshot,
    DebugLogStatus,

    // Wave 2A: Built-in Debug & CSP-Immune Annotation Browser (`hex-browser`)
    GetBrowserFrameSummary {
        session_id: SessionId,
    },
    /// Reads a bounded raw-byte slice (`max_bytes <= MAX_BROWSER_FRAME_CHUNK_BYTES`) of a
    /// captured in-memory browser frame for authorized host preview rendering.
    ReadBrowserFrameChunk {
        session_id: SessionId,
        sequence: SafeU64,
        offset: SafeU64,
        max_bytes: SafeU64,
    },
    GetBrowserDiagnostics {
        session_id: SessionId,
        limit: Option<u32>,
    },

    // D16/D18: Git Worktree Lifecycle & GitHub Ecosystem (`hex-daemon::scm`)
    ListWorktrees {
        workspace_scope_id: WorkspaceScopeId,
    },
    FetchGitHubSummary {
        account_scope: ScmAccountScope,
        repository: String,
        query: GitHubQueryKind,
        priority: ScmRequestPriority,
    },

    // D18/D19: Centralized MCP Multiplexer & Layered Skills (`hex-daemon::mcp` & `skills`)
    ListMcpServers {
        workspace_scope_id: Option<WorkspaceScopeId>,
    },
    ListSkills {
        workspace_scope_id: Option<WorkspaceScopeId>,
        bot_id: Option<BotId>,
    },

    // D21: Hot-Upgrade Snapshot Status & Restart Self-Recovery Queue (`hex-daemon::upgrade`)
    GetUpgradeStatus,
    ListRecoveryCheckpoints {
        include_terminal: bool,
    },

    // Wave 3 Group 1: Direct Model Services (host-managed credentials, zero plaintext)
    ListProviderPresets,
    ListServices,
    GetService {
        service_id: ServiceId,
    },
    FetchServiceModels {
        service_or_draft_id: String,
        cursor: Option<String>,
    },

    // Wave 3 Group 2: Bot -> Agent -> Model -> Effort cascading options
    ListAgentOptions {
        session_id: Option<SessionId>,
        bot_id: BotId,
    },

    // Wave 3 Group 3: Multi-window subscription quota (5h + 7d + 3-tier trust)
    GetQuotaWindows {
        backend_id: Option<BackendId>,
    },

    // Wave 3 Group 4: Host Keep Awake power lease
    GetKeepAwake,

    // Wave 3 Group 5: CLI / ACP update detection
    CheckBackendUpdate {
        backend_id: Option<BackendId>,
    },

    // Wave 3 Group 6: Registered workspaces, connectors, Look-Around & unified Needs You
    ListProjects {
        include_archived: bool,
    },
    ListConnectors,
    ListLookAroundSuggestions {
        bot_id: Option<BotId>,
        include_resolved: bool,
    },
    ListNeedsYou {
        workspace_scope_id: Option<WorkspaceScopeId>,
        include_resolved: bool,
    },

    // Wave 3 Group 7: Conversation working state (turn diff)
    GetTurnDiff {
        session_id: SessionId,
        turn_id: Option<TurnId>,
    },

    // Wave 3 D29-8: Built-in workspace IDE safe file read/list RPCs
    /// Lists entries inside a bound workspace root scoped to an active session.
    ///
    /// Security & containment contract:
    /// - `session_id` is mandatory (non-optional); missing `session_id` is rejected during
    ///   deserialization.
    /// - `rel_dir` MUST NOT be an absolute path, MUST NOT contain `..` traversal segments,
    ///   and MUST NOT escape the bound workspace root; `hex-daemon` enforces `session_id` +
    ///   `scope_id` validation and `O_NOFOLLOW` live symlink isolation.
    ListWorkspaceFiles {
        session_id: SessionId,
        scope_id: WorkspaceScopeId,
        rel_dir: Option<String>,
        max_entries: Option<u32>,
    },
    /// Reads a bounded UTF-8 file (max 48 KiB body) inside a bound workspace root scoped to an
    /// active session.
    ///
    /// Security & containment contract:
    /// - `session_id` is mandatory (non-optional); missing `session_id` is rejected during
    ///   deserialization.
    /// - `rel_path` MUST NOT be an absolute path, MUST NOT contain `..` traversal segments,
    ///   and MUST NOT escape the bound workspace root; `hex-daemon` enforces `session_id` +
    ///   `scope_id` validation, 48 KiB UTF-8 body cap, and `O_NOFOLLOW` live symlink isolation.
    ReadWorkspaceFile {
        session_id: SessionId,
        scope_id: WorkspaceScopeId,
        rel_path: String,
        max_bytes: Option<u32>,
    },

    // Wave 3.2A: Chunked attachment preview & avatar reads (`<= MAX_MEDIA_CHUNK_BYTES = 32 KiB`)
    /// Reads a bounded raw-byte slice (`max_bytes <= MAX_MEDIA_CHUNK_BYTES`) of a content-addressed
    /// staged attachment preview thumbnail.
    ReadAttachmentPreview {
        preview_hash: Sha256Hex,
        offset: SafeU64,
        max_bytes: SafeU64,
    },
    /// Reads a bounded raw-byte slice (`max_bytes <= MAX_MEDIA_CHUNK_BYTES`) of a content-addressed
    /// persisted Bot or Group avatar image.
    ReadAvatar {
        avatar_hash: Sha256Hex,
        offset: SafeU64,
        max_bytes: SafeU64,
    },

    // Wave 3.2A: Global application settings snapshot
    GetAppSettings,

    // Wave 3.2B-1: Collaborative group task board, global FTS5 history search,
    // chunked redacted Markdown export, and workspace instruction / `.hexignore` policy
    /// Lists persisted collaborative tasks filtered optionally by group or session (`limit <= 50`).
    ListGroupTasks {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<GroupId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        #[serde(default)]
        include_closed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
    },
    /// Loads a single collaborative task along with paginated comments (`comment_limit <= 50`).
    GetGroupTask {
        task_id: GroupTaskId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment_limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment_offset: Option<u32>,
    },
    /// Executes bounded cross-session FTS5 history search (`limit <= 50`, `offset <= 500`, `<= 45 KiB`).
    SearchHistory {
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
        #[serde(default)]
        include_archived: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
    },
    ReadTimelineEntryTextChunk {
        session_id: SessionId,
        seq: SafeU64,
        offset: SafeU64,
        max_bytes: SafeU64,
    },
    /// Exports a redacted Markdown transcript slice (`max_bytes <= MAX_MEDIA_CHUNK_BYTES`).
    ExportSessionMarkdown {
        session_id: SessionId,
        #[serde(default)]
        include_tool_summaries: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bytes: Option<SafeU64>,
    },
    /// Returns an on-demand read-only snapshot of workspace instructions and `.hexignore` shield state.
    GetWorkspaceContextPolicy {
        session_id: SessionId,
    },

    // Wave 3.3B (2D): Daemon SQLite per-session composer draft hydration
    GetSessionDraft {
        session_id: SessionId,
    },

    // Wave 3.4A: Hot-upgrade discovery/UI resume, on-demand quota refresh, storage telemetry,
    // unified redacted audit log, zero-secret config backup, ecosystem scan, and slash catalog
    CheckAppUpdate,
    GetUiResumeState,
    RefreshQuotaWindows {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backend_id: Option<BackendId>,
    },
    GetStorageSummary,
    QueryAuditLog {
        #[serde(default)]
        filter: AuditLogFilter,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_ms: Option<SafeU64>,
        limit: u16,
    },
    ExportConfigBackup,
    PreviewConfigBackupImport {
        payload_json: String,
        mode: ConfigImportMode,
    },
    ScanEcosystemConfigs {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
    },
    ListSlashCommands {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_id: Option<BotId>,
    },

    // Wave 3.4B: Dual-track voice STT model catalog & unified Active Runs projection
    ListSttModels,
    ListActiveRuns,

    // ADE-CORE-P0: GitHub remote/log queries, 2 MiB chunked IDE reads, and managed dev server queries
    /// Resolves authoritative Git remote coordinates for a bound workspace (`P0-8`).
    ResolveWorkspaceGitRemote {
        workspace_scope_id: WorkspaceScopeId,
    },
    /// Fetches redacted failure logs (`max_bytes <= 16 KiB`) for a failed GitHub CI check run (`P0-8`).
    FetchGitHubFailedCheckLogs {
        account_scope: ScmAccountScope,
        repository: String,
        run_id: SafeU64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bytes: Option<u32>,
    },
    /// Reads a bounded chunk (`max_bytes <= 32 KiB`, file `<= 2 MiB`) from a bound workspace file (`P0-10`, `INV-ADE-26`).
    ReadWorkspaceFileChunk {
        session_id: SessionId,
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        offset_bytes: SafeU64,
        max_bytes: u32,
    },
    /// Lists managed background dev server processes owned by `session_id` (`P0-3`, `INV-ADE-09`).
    ListManagedProcesses {
        session_id: SessionId,
    },
    /// Reads incremental redacted logs (`max_bytes <= 16 KiB`) for a session-owned managed process (`P0-3`, `INV-ADE-10`).
    ReadManagedProcessLog {
        session_id: SessionId,
        proc_id: ManagedProcessId,
        cursor: SafeU64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bytes: Option<u32>,
    },
    /// Lists loopback TCP listening ports owned by `session_id`'s managed process tree (`P0-3`, `INV-ADE-10`).
    ListManagedPorts {
        session_id: SessionId,
    },

    // Wave 3.5: AI virtual employee hiring & speech synthesis configuration (`10s` read bucket)
    GetActiveHiringSession,
    GetSpeechConfig,

    // Demo v3.8 / ADE-CORE-P1A: Working-Tree Git, Quick Open, Workspace Search, Diagnostics, Trash Inspect
    GetGitWorkingStatus {
        workspace_scope_id: WorkspaceScopeId,
    },
    GetGitWorkingDiff {
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        #[serde(default)]
        staged: bool,
    },
    ListGitBranches {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    GetGitCommitLog {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    ListGitStashes {
        workspace_scope_id: WorkspaceScopeId,
    },
    QuickOpenFiles {
        workspace_scope_id: WorkspaceScopeId,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_session_id: Option<SessionId>,
    },
    SearchWorkspaceCode {
        workspace_scope_id: WorkspaceScopeId,
        query: String,
        #[serde(default)]
        is_regex: bool,
        #[serde(default)]
        case_sensitive: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_glob: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exclude_glob: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_matches: Option<u32>,
    },
    GetWorkspaceDiagnostics {
        workspace_scope_id: WorkspaceScopeId,
    },
    InspectWorkspaceEntryForTrash {
        session_id: SessionId,
        scope_id: WorkspaceScopeId,
        rel_path: String,
    },

    // Demo v3.8 Wave 1B (item:692): Session × ContextEpoch lossless in-place session rotation
    ListContextEpochs {
        session_id: SessionId,
        #[serde(default)]
        include_archived: bool,
    },
    GetEpochCapsule {
        session_id: SessionId,
        capsule_id: UuidV7,
    },
    GetEpochPolicy {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },

    // ADE-CORE-P1B/P1C + D61 Stage 1 Queries
    ListExternalMcpServers {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
    },
    ListUserHooks {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
    },
    GetAskWizard {
        wizard_id: UuidV7,
    },
    ListAskWizards {
        session_id: SessionId,
        #[serde(default)]
        include_terminal: bool,
    },
    ListQuestionBubbles {
        parent_session_id: SessionId,
        #[serde(default)]
        include_resolved: bool,
    },
    GetCliInteropLease {
        session_id: SessionId,
    },
    ListCliAdapterManifests,

    // ADE-CORE-P2 Wave P2-A Queries
    LspGotoDefinition {
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        position: LspPosition,
    },
    LspHover {
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        position: LspPosition,
    },
    LspFindReferences {
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        position: LspPosition,
        #[serde(default)]
        include_declaration: bool,
    },
    GetRepoMap {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        #[serde(default)]
        mentioned_paths: Vec<String>,
    },
    GetLspHostStatus,
    GetVerifyPulse {
        session_id: SessionId,
    },
    GetShadowPrecompactStatus {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_id: Option<BotId>,
    },

    // ADE-CORE-P2 Wave P2-B Queries
    GetWorktreePoolStatus {
        workspace_scope_id: WorkspaceScopeId,
    },
    ListWorkspaceSets,
    ListUnifiedThreads {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status_facet: Option<ThreadStatusFacet>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backend_id: Option<BackendId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    RunDoctorChecks {
        #[serde(default)]
        include_ai_guidance: bool,
    },

    // ADE-CORE-P2 Wave P2-C Queries
    ListAccountProfiles {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
    },
    PreviewAccountSwitch {
        session_id: SessionId,
        bot_id: BotId,
        target_account_id: String,
    },
    GetSecretProviderStatus,
}

/// Read-only `Query` channel responses paired 1:1 with [`QueryRequest`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum QueryResponse {
    ProtocolInfo {
        info: ProtocolVersionInfo,
        host: ExecutionHostId,
    },
    BoundWorkspaces {
        workspaces: Vec<WorkspaceScope>,
    },
    SessionList {
        sessions: Vec<SessionSummary>,
    },
    SessionLoaded {
        snapshot: Box<CanonicalSessionSnapshot>,
    },
    BotList {
        bots: Vec<Bot>,
    },
    BotDetail {
        bot: Bot,
    },
    GroupList {
        groups: Vec<Group>,
    },
    GroupDetail {
        group: Group,
    },
    FallbackChainList {
        chains: Vec<FallbackChain>,
    },
    MemoryList {
        entries: Vec<MemoryEntry>,
    },
    BackendList {
        backends: Vec<AgentBackendStatus>,
    },
    UsageReport {
        report: Box<UsageReport>,
    },
    UsageExport {
        export: UsageExportPayload,
    },
    CuaRun {
        run: Option<CuaRunSnapshot>,
    },
    CuaGlobalSnapshot {
        snapshot: CuaGlobalSnapshot,
    },
    DebugLogStatus {
        status: DebugLogStatus,
    },
    BrowserFrameSummary {
        session_id: SessionId,
        state: BrowserSessionLifecycleState,
        frame: Option<BrowserFrameSummary>,
    },
    BrowserFrameChunk {
        session_id: SessionId,
        sequence: SafeU64,
        mime_type: String,
        total_bytes: SafeU64,
        offset: SafeU64,
        data_base64: String,
        next_offset: Option<SafeU64>,
        done: bool,
    },
    BrowserDiagnostics {
        diagnostics: BrowserDiagnosticsSnapshot,
    },
    WorktreeList {
        workspace_scope_id: WorkspaceScopeId,
        worktrees: Vec<WorktreeSummary>,
    },
    GitHubSummary {
        summary: Box<GitHubSummaryPage>,
    },
    McpServerList {
        servers: Vec<McpServerSummary>,
    },
    SkillCatalog {
        manifests: Vec<SkillManifestSummary>,
        bindings: Vec<SkillBindingSummary>,
    },
    UpgradeStatus {
        status: UpgradeStatusSnapshot,
    },
    RecoveryCheckpointList {
        queue: RecoveryQueueSnapshot,
    },

    // Wave 3 Query Responses
    ProviderPresetList {
        revision: SafeU64,
        presets: Vec<ProviderPresetView>,
    },
    ServiceList {
        services: Vec<ServiceView>,
    },
    ServiceDetail {
        service: ServiceView,
    },
    ServiceModelPage {
        page: ServiceModelPage,
    },
    AgentOptions {
        options: BotAgentOptionsSnapshot,
    },
    QuotaWindows {
        backend_id: Option<BackendId>,
        windows: Vec<QuotaWindow>,
        observed_at_ms: SafeU64,
    },
    KeepAwake {
        state: KeepAwakeState,
    },
    BackendUpdateList {
        updates: Vec<BackendUpdateInfo>,
    },
    ProjectList {
        projects: Vec<ProjectEntry>,
    },
    ConnectorList {
        connectors: Vec<ConnectorView>,
    },
    LookAroundSuggestionList {
        suggestions: Vec<LookAroundSuggestion>,
    },
    NeedsYouList {
        entries: Vec<NeedsYouEntry>,
    },
    TurnDiff {
        diff: TurnDiffSnapshot,
    },
    WorkspaceFiles {
        scope_id: WorkspaceScopeId,
        entries: Vec<WorkspaceFileEntry>,
    },
    WorkspaceFileContent {
        file: WorkspaceFileContent,
    },

    // Wave 3.2A Query Responses
    AttachmentPreviewChunk {
        preview_hash: Sha256Hex,
        mime_type: String,
        total_bytes: SafeU64,
        offset: SafeU64,
        data_base64: String,
        next_offset: Option<SafeU64>,
        done: bool,
    },
    AvatarChunk {
        avatar_hash: Sha256Hex,
        mime_type: String,
        total_bytes: SafeU64,
        offset: SafeU64,
        data_base64: String,
        next_offset: Option<SafeU64>,
        done: bool,
    },
    AppSettings {
        settings: AppSettings,
    },

    // Wave 3.2B-1 Query Responses
    GroupTaskList {
        tasks: Vec<GroupTask>,
        total_count: SafeU64,
        has_more: bool,
    },
    GroupTaskDetail {
        task: GroupTask,
        comments: Vec<GroupTaskComment>,
        has_more_comments: bool,
    },
    HistorySearchResults {
        hits: Vec<HistorySearchHit>,
        total_hits: SafeU64,
        has_more: bool,
        elapsed_ms: SafeU64,
    },
    TimelineEntryTextChunk {
        session_id: SessionId,
        seq: SafeU64,
        content_sha256: Sha256Hex,
        total_bytes: SafeU64,
        offset: SafeU64,
        text_chunk: String,
        next_offset: Option<SafeU64>,
        done: bool,
    },
    SessionMarkdownChunk {
        session_id: SessionId,
        suggested_filename: String,
        content_sha256: Sha256Hex,
        total_bytes: SafeU64,
        offset: SafeU64,
        markdown_chunk: String,
        next_offset: Option<SafeU64>,
        done: bool,
    },
    WorkspaceContextPolicy {
        policy: WorkspaceContextPolicySnapshot,
    },

    // Wave 3.3B Query Responses
    SessionDraft {
        draft: Option<SessionDraft>,
    },

    // Wave 3.4A Query Responses
    AppUpdateInfo {
        info: AppUpdateAvailability,
    },
    UiResumeState {
        state: UiResumeState,
    },
    StorageSummary {
        summary: StorageSummary,
    },
    AuditLogPage {
        entries: Vec<AuditLogEntry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_before_ms: Option<SafeU64>,
        has_more: bool,
    },
    ConfigBackupExported {
        backup: ConfigBackupExport,
    },
    ConfigBackupPreview {
        preview: ConfigImportPreview,
    },
    EcosystemScanResult {
        items: Vec<EcosystemImportItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ai_conflict_hint: Option<String>,
        scanned_at_ms: SafeU64,
    },
    SlashCommandCatalog {
        commands: Vec<SlashCommandEntry>,
    },

    // Wave 3.4B Query Responses
    SttModelList {
        models: Vec<SttModelStatus>,
    },
    ActiveRunList {
        runs: Vec<ActiveRunEntry>,
        snapshot_at_ms: SafeU64,
    },

    // ADE-CORE-P0 Query Responses
    WorkspaceGitRemote {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<GitRemoteInfo>,
    },
    GitHubFailedCheckLogs {
        account_scope: ScmAccountScope,
        repository: String,
        run_id: SafeU64,
        log_excerpt: String,
        truncated: bool,
        redacted: bool,
        fetched_at_ms: SafeU64,
    },
    WorkspaceFileChunk {
        session_id: SessionId,
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        chunk_base64: String,
        offset_bytes: SafeU64,
        chunk_bytes: u32,
        total_bytes: SafeU64,
        sha256: Sha256Hex,
        eof: bool,
    },
    ManagedProcessList {
        session_id: SessionId,
        processes: Vec<ManagedProcessSummary>,
        max_per_session: u32,
    },
    ManagedProcessLog {
        session_id: SessionId,
        proc_id: ManagedProcessId,
        cursor: SafeU64,
        next_cursor: SafeU64,
        dropped_bytes: SafeU64,
        log_chunk: String,
        redacted: bool,
        eof: bool,
    },
    ManagedPortList {
        session_id: SessionId,
        ports: Vec<ManagedPortSummary>,
        scanned_at_ms: SafeU64,
    },

    // Wave 3.5 Query Responses
    ActiveHiringSession {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<Box<HiringSessionView>>,
    },
    SpeechConfig {
        config: SpeechConfigView,
    },

    // Demo v3.8 / ADE-CORE-P1A Query Responses
    GitWorkingStatus {
        status: GitWorkingStatus,
    },
    GitWorkingDiff {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        staged: bool,
        entry: DiffFileEntry,
        #[serde(default)]
        truncated: bool,
    },
    GitBranchList {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        branches: Vec<GitBranchEntry>,
        #[serde(default)]
        truncated: bool,
    },
    GitCommitLog {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        commits: Vec<GitCommitEntry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_cursor: Option<String>,
        #[serde(default)]
        has_more: bool,
    },
    GitStashList {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        stashes: Vec<GitStashEntry>,
    },
    QuickOpenFileList {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        hits: Vec<QuickOpenFileHit>,
        #[serde(default)]
        indexed_files: u32,
        #[serde(default)]
        elapsed_ms: SafeU64,
    },
    WorkspaceCodeSearchResults {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        matches: Vec<WorkspaceCodeMatch>,
        #[serde(default)]
        truncated: bool,
        #[serde(default)]
        elapsed_ms: SafeU64,
    },
    WorkspaceDiagnostics {
        snapshot: WorkspaceDiagnosticsSnapshot,
    },
    WorkspaceEntryTrashInfo {
        scope_id: WorkspaceScopeId,
        info: TrashInspectResult,
    },

    // Demo v3.8 Wave 1B (item:692): Session × ContextEpoch lossless in-place session rotation
    ContextEpochList {
        session_id: SessionId,
        #[serde(default)]
        room_boundary_seq: SafeU64,
        #[serde(default)]
        epochs: Vec<BotContextEpochSummary>,
        #[serde(default)]
        member_usage: Vec<BotContextUsageEntry>,
    },
    EpochCapsuleDetail {
        capsule: EpochCapsuleView,
    },
    EpochPolicyDetail {
        effective: EpochRotationPolicy,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        room_override: Option<EpochRotationPolicy>,
        global_default: EpochRotationPolicy,
    },

    // ADE-CORE-P1B/P1C + D61 Stage 1 Query Responses
    ExternalMcpServerList {
        servers: Vec<McpServerConfig>,
        #[serde(default)]
        workspace_approvals: Vec<McpWorkspaceApproval>,
    },
    UserHookList {
        hooks: Vec<UserToolHookSpec>,
        #[serde(default)]
        workspace_approvals: Vec<HookWorkspaceApproval>,
    },
    AskWizardDetail {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wizard: Option<Box<AskWizardView>>,
    },
    AskWizardList {
        session_id: SessionId,
        wizards: Vec<AskWizardView>,
    },
    QuestionBubbleList {
        parent_session_id: SessionId,
        bubbles: Vec<QuestionBubbleView>,
    },
    CliInteropLeaseDetail {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<Box<CliInteropLeaseView>>,
    },
    CliAdapterManifestList {
        manifests: Vec<CliAdapterManifest>,
    },

    // ADE-CORE-P2 Wave P2-A Query Responses
    LspLocations {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        locations: Vec<LspLocation>,
        #[serde(default)]
        truncated: bool,
    },
    LspHoverResult {
        workspace_scope_id: WorkspaceScopeId,
        result: LspHoverResult,
    },
    RepoMapSnapshot {
        snapshot: RepoMapSnapshot,
    },
    LspHostStatus {
        status: LspHostStatus,
    },
    VerifyPulse {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        envelope: Option<VerifyPulseEnvelope>,
    },
    ShadowPrecompactStatus {
        session_id: SessionId,
        #[serde(default)]
        statuses: Vec<ShadowPrecompactStatus>,
    },

    // ADE-CORE-P2 Wave P2-B Query Responses
    WorktreePoolStatus {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        slots: Vec<WorktreePoolSlotView>,
        #[serde(default)]
        low_disk_paused: bool,
    },
    WorkspaceSetList {
        #[serde(default)]
        sets: Vec<WorkspaceSetView>,
    },
    UnifiedThreadList {
        #[serde(default)]
        rows: Vec<UnifiedThreadRow>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_cursor: Option<String>,
        #[serde(default)]
        has_more: bool,
    },
    DoctorReport {
        report: DoctorReport,
    },

    // ADE-CORE-P2 Wave P2-C Query Responses
    AccountProfileList {
        #[serde(default)]
        profiles: Vec<AccountProfileView>,
    },
    AccountSwitchPreview {
        preview: AccountSwitchPreview,
    },
    SecretProviderStatus {
        #[serde(default)]
        providers: Vec<SecretProviderStatusEntry>,
    },
}

/// State-mutating `Command` channel requests across Views 1-4.
///
/// Strictly non-authoritative DTOs: never carry plaintext API keys, tokens, or raw OS handles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CommandRequest {
    // View 1: Instant Chat & Workspace Binding
    /// Host-trusted directory binding (D04 / W1-02 security boundary).
    ///
    /// Security constraint: MUST ONLY be invoked by the trusted desktop Rust host after an
    /// explicit macOS native folder picker or OS drag-and-drop gesture. NEVER trust renderer
    /// code to forge filesystem paths or hashed scope identifiers; `hex-daemon` canonicalizes
    /// `raw_path`, derives the `git-common-dir` SHA-256 scope identifier, and mints the
    /// authoritative `AuthGate` workspace binding.
    BindWorkspacePath {
        raw_path: String,
    },
    /// Releases/cancels a host-bound workspace authorization by its derived scope identifier.
    UnbindWorkspace {
        workspace_scope_id: WorkspaceScopeId,
    },
    /// Creates a new canonical session.
    ///
    /// Security boundary: NEVER accepts `permission_mode`; new sessions start at the safe
    /// default (`ControlledApproval`) and any privilege escalation MUST go through
    /// `CommandRequest::SetSessionPermissionMode` with host approval enforcement.
    CreateSession {
        target: SessionTarget,
        workspace: WorkspaceScope,
        title: Option<String>,
        #[serde(default)]
        is_instant: bool,
    },
    BindWorkspace {
        session_id: SessionId,
        workspace: WorkspaceScope,
    },
    SwitchWorkspace {
        session_id: SessionId,
        workspace: WorkspaceScope,
    },
    DetachWorkspace {
        session_id: SessionId,
    },
    SendMessage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retire_queued_item_id: Option<Box<str>>,
        session_id: SessionId,
        text: String,
        /// Legacy/inline attachment references (`FileRef` / `ElementAnnotation` only).
        ///
        /// Security & D40 single-source-of-truth contract: inbound `SendMessage.attachments`
        /// MUST NOT carry `MessageAttachment::StagedAsset`; staged files, images, and folders
        /// MUST be submitted exclusively via `attachment_tokens`, which `hex-daemon` consumes,
        /// verifies, and authoritatively projects into `TimelineEntryKind::UserMessage`.
        attachments: Vec<MessageAttachment>,
        mentions: Vec<BotId>,
        override_backend_id: Option<BackendId>,
        override_model_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<ReplyReference>,
        /// Single-use host-minted tokens (`AttachmentPurpose::ComposerAttachment`) consumed and
        /// verified by `hex-daemon` to authoritatively mint `MessageAttachment::StagedAsset`
        /// entries on the committed `TimelineEntryKind::UserMessage`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachment_tokens: Vec<AttachmentToken>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_target: Option<ReplyTarget>,
        /// Optional structured line/hunk review annotations from DiffWorkbenchPane (`<= 16`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        diff_annotations: Vec<DiffAnnotationRef>,
    },
    CancelTurn {
        session_id: SessionId,
        turn_id: TurnId,
    },
    SwitchTurnBackend {
        session_id: SessionId,
        turn_id: Option<TurnId>,
        bot_id: BotId,
        target_backend_id: BackendId,
        target_model_id: String,
        policy: MidTurnSwitchPolicy,
    },

    // View 2: Bot, Group, FallbackChain, AI Compose, Soul & Dual-Layer Memory
    UpsertBot {
        bot_id: Option<BotId>,
        display_name: String,
        color_token: String,
        soul_markdown: String,
        fallback_chain_id: FallbackChainId,
        tool_permissions: ToolPermissionProfile,
        #[serde(default)]
        default_workspace_id: Option<WorkspaceScopeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capability_overrides: Option<Vec<CapabilityOverride>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        look_around: Option<LookAroundConfig>,
    },
    DeleteBot {
        bot_id: BotId,
    },
    UpdateBotSoul {
        bot_id: BotId,
        expected_soul_rev: SafeU64,
        markdown: String,
    },
    PolishBotSoul {
        bot_id: BotId,
        mode: SoulPolishMode,
    },
    UpsertGroup {
        group_id: Option<GroupId>,
        display_name: String,
        color_token: String,
        member_bot_ids: Vec<BotId>,
        policy: GroupPolicy,
    },
    DeleteGroup {
        group_id: GroupId,
    },
    UpsertFallbackChain {
        chain_id: Option<FallbackChainId>,
        name: String,
        shared: bool,
        slots: Vec<FallbackSlot>,
    },
    DeleteFallbackChain {
        chain_id: FallbackChainId,
    },
    StartComposeDraft {
        request: ComposeDraftRequest,
    },
    ConfirmComposeDraft {
        request: ConfirmDraftRequest,
    },
    /// Idempotently cancels an in-flight or awaiting-confirmation compose draft.
    CancelComposerDraft {
        draft_id: DraftId,
    },
    UpsertMemory {
        memory_id: Option<MemoryId>,
        scope: MemoryScope,
        kind: MemoryKind,
        content: String,
        pinned: bool,
    },
    SetMemoryPinned {
        memory_id: MemoryId,
        pinned: bool,
    },
    DeleteMemory {
        memory_id: MemoryId,
    },
    UndoDeleteMemory {
        memory_id: MemoryId,
    },

    // View 3: Engine Probe, Guided Onboarding & Keychain Handle Binding
    ProbeAllBackends {
        include_login_shell_path: bool,
    },
    GuideBackend {
        backend_id: BackendId,
        action: GuideAction,
    },
    BindBackendCredential {
        backend_id: BackendId,
        credential_handle_id: CredentialHandleId,
        redacted_fingerprint: String,
    },

    // View 4 (Wave 2 reserved): Non-preemptive CUA Emergency Stop & Control
    EmergencyStopCua {
        session_id: Option<SessionId>,
    },
    ControlCuaRun {
        cua_run_id: CuaRunId,
        action: CuaControlAction,
    },
    AckCuaShortcutReady {
        instance_epoch: SafeU64,
        request_id: String,
        registered: bool,
    },

    // D20 local debug logging controls & scoped export/cleanup
    SetDebugLogging {
        enabled: bool,
    },
    ExportDebugBundle {
        workspace_scope_id: Option<WorkspaceScopeId>,
    },
    ClearDebugLogs {
        workspace_scope_id: Option<WorkspaceScopeId>,
    },

    // Wave 2A: Built-in Debug & CSP-Immune Annotation Browser (`hex-browser`)
    OpenBrowserSession {
        session_id: SessionId,
        viewport: Option<BrowserViewport>,
    },
    CloseBrowserSession {
        session_id: SessionId,
    },
    NavigateBrowser {
        session_id: SessionId,
        action: BrowserNavigationAction,
    },
    SetBrowserScreencast {
        session_id: SessionId,
        active: bool,
    },
    CaptureBrowserFrame {
        session_id: SessionId,
    },
    AnnotateBrowserElement {
        session_id: SessionId,
        frame_id: FrameId,
        point: ImagePoint,
        user_note: String,
    },
    DispatchBrowserInput {
        session_id: SessionId,
        action: BrowserInputAction,
    },

    // D16/D18: Git Worktree Lifecycle & Human-Confirmed Push/Setup Hook TOCTOU Gate
    CreateManagedWorktree {
        workspace_scope_id: WorkspaceScopeId,
        branch_name: String,
        base_ref: Option<String>,
        account_scope: Option<ScmAccountScope>,
    },
    SwitchWorktreeBranch {
        worktree_id: WorktreeId,
        branch_name: String,
    },
    SelectActiveWorktree {
        workspace_scope_id: WorkspaceScopeId,
        worktree_id: WorktreeId,
    },
    /// Two-stage managed worktree reclaim transition.
    ///
    /// Contract invariant: `hex-daemon::scm` MUST refuse `CheckoutKind::SharedCheckout` and
    /// any worktree with active turns fail-closed.
    ReclaimManagedWorktree {
        worktree_id: WorktreeId,
        stage: WorktreeReclaimStage,
    },
    PrepareScmHookPlan {
        worktree_id: WorktreeId,
        action: ScmHookActionKind,
        hooks_enabled_by_user: bool,
    },
    /// Triggers Push or Worktree Setup execution after human review of `(device_id, inode, sha256)`
    /// hook identities.
    ///
    /// Security boundary: NEVER carries a serialized `Authorized<HumanPrincipal, ApproveOp>`;
    /// `hex-daemon::auth` mints and consumes the native human permit internally and rescans files.
    ExecuteApprovedScmHook {
        plan_id: HookPlanId,
        worktree_id: WorktreeId,
        expected_combined_digest: Sha256Hex,
        verified_identities: Vec<HookFileIdentity>,
        hooks_enabled_by_user: bool,
    },

    // D18/D19: Centralized MCP Multiplexer & Bot Skill Bindings
    ControlMcpServer {
        server_id: McpServerId,
        action: McpServerControlAction,
    },
    BindBotSkill {
        bot_id: BotId,
        workspace_scope_id: Option<WorkspaceScopeId>,
        skill_name: String,
        content_digest: Sha256Hex,
        credential_ref: Option<SecretRefDescriptor>,
    },
    UnbindBotSkill {
        bot_id: BotId,
        workspace_scope_id: Option<WorkspaceScopeId>,
        skill_name: String,
    },

    // D18: Pure-Rust PTY & Express Lane Input
    StartPtySession {
        session_id: Option<SessionId>,
        workspace_scope_id: Option<WorkspaceScopeId>,
        dimensions: PtyDimensions,
        initial_label: Option<String>,
    },
    WritePtyInput {
        pty_session_id: PtySessionId,
        data: String,
        lane: PtyInputLane,
    },
    ResizePtySession {
        pty_session_id: PtySessionId,
        dimensions: PtyDimensions,
    },
    TerminatePtySession {
        pty_session_id: PtySessionId,
        force: bool,
    },

    // D21: One-Click Human Resolution for `OutcomeUnknown` / `PendingHumanApproval` Checkpoints
    ResolveRecoveryCheckpoint {
        command_id: CommandId,
        action_id: ActionId,
        decision: RecoveryHumanDecision,
        /// Fresh command identifier supplied when confirming a post-human-review resume.
        new_command_id: Option<CommandId>,
    },

    // Wave 3 Group 1: Direct Model Services (host-managed credentials, zero plaintext)
    PrepareService {
        draft: ServiceDraftInput,
        expected_rev: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_service_id: Option<ServiceId>,
    },
    /// Initiates host-side Keychain credential enrollment for a prepared draft.
    ///
    /// Security boundary: NEVER accepts or returns plaintext API keys; returns single-use
    /// [`CredentialReceiptId`] binding metadata only.
    BeginCredentialEnrollment {
        draft_id: ServiceDraftId,
    },
    CreateService {
        command_id: CommandId,
        draft_id: ServiceDraftId,
        credential_receipt_id: Option<CredentialReceiptId>,
        enabled: bool,
    },
    UpdateService {
        command_id: CommandId,
        service_id: ServiceId,
        expected_rev: SafeU64,
        draft_id: ServiceDraftId,
        credential_receipt_id: Option<CredentialReceiptId>,
    },
    SetServiceEnabled {
        command_id: CommandId,
        service_id: ServiceId,
        expected_rev: SafeU64,
        enabled: bool,
    },
    DeleteService {
        command_id: CommandId,
        service_id: ServiceId,
        expected_rev: SafeU64,
    },
    TestService {
        service_or_draft_id: String,
        mode: ServiceTestMode,
        model_id: Option<String>,
    },
    SetBackgroundUtilityRoute {
        command_id: CommandId,
        service_id: Option<ServiceId>,
        model_id: Option<String>,
    },

    // Wave 3 Group 2: Bot -> Agent -> Model -> Effort turn selection & structured handoff
    SelectTurnModel {
        session_id: SessionId,
        bot_id: BotId,
        backend_id: BackendId,
        model_id: String,
        effort: Option<String>,
        expected_rev: SafeU64,
        policy: MidTurnSwitchPolicy,
    },

    // Wave 3 Group 4: Host Keep Awake power lease control
    SetKeepAwakeMode {
        mode: KeepAwakeMode,
        ttl_ms: Option<SafeU64>,
        reason: Option<String>,
    },

    // Wave 3 Group 5: CLI / ACP safe-channel update planning & confirmation
    PrepareBackendUpdate {
        backend_id: BackendId,
    },
    ConfirmBackendUpdate {
        plan_id: BackendUpdatePlanId,
        expected_pin: Sha256Hex,
        approval_receipt_id: ApprovalReceiptId,
    },

    // Wave 3 Group 6: Registered workspaces (`ProjectEntry`), connectors, Look-Around & Needs You
    AddProject {
        workspace: WorkspaceScope,
        display_name: Option<String>,
        default_bot_id: Option<BotId>,
        rules_markdown: Option<String>,
        pinned: bool,
    },
    UpdateProject {
        project_id: ProjectId,
        expected_rev: SafeU64,
        display_name: Option<String>,
        default_bot_id: Option<BotId>,
        rules_markdown: Option<String>,
        pinned: Option<bool>,
        archived: Option<bool>,
    },
    RemoveProject {
        project_id: ProjectId,
        expected_rev: SafeU64,
    },
    PrepareConnectorAuth {
        connector_id: Option<ConnectorId>,
        kind: ConnectorKind,
        requested_scopes: Vec<String>,
        workspace_hint: Option<String>,
    },
    /// Completes host-side connector authorization for a prepared challenge.
    ///
    /// Security boundary: NEVER accepts plaintext OAuth tokens or API secrets; binds only a
    /// host-minted single-use [`CredentialReceiptId`] when credential enrollment is required.
    CompleteConnectorAuth {
        command_id: CommandId,
        connector_id: ConnectorId,
        challenge_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        credential_receipt_id: Option<CredentialReceiptId>,
    },
    DisconnectConnector {
        connector_id: ConnectorId,
        expected_rev: SafeU64,
    },
    UpdateLookAroundConfig {
        bot_id: BotId,
        config: LookAroundConfig,
    },
    TriggerLookAround {
        bot_id: BotId,
        workspace_scope_id: Option<WorkspaceScopeId>,
    },
    DispatchLookAroundSuggestion {
        suggestion_id: LookAroundSuggestionId,
        target_session_id: Option<SessionId>,
    },
    /// Resolves a unified Needs You inbox entry.
    ///
    /// Security boundary: MUST reject entries carrying `NeedsYouDetail::ToolApproval`; interactive
    /// harness tool approvals are settled exclusively via `CommandRequest::ResolveToolApproval`.
    ResolveNeedsYou {
        item_id: NeedsYouEntryId,
        decision: NeedsYouDecision,
        note: Option<String>,
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },

    // Wave 3 Group 7: Conversation working state (ProposedPlan, Turn Checkpoint, Context Compact)
    ReviewProposedPlan {
        session_id: SessionId,
        plan_id: ProposedPlanId,
        approved: bool,
        revision_note: Option<String>,
        /// Optional target permission mode applied atomically on human plan approval (`P0-6`, `INV-ADE-02`/`INV-ADE-24`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transition_to_mode: Option<SessionPermissionMode>,
        /// Host-minted single-use human approval receipt required when `approved == true` and
        /// `transition_to_mode` escalates to `WorkspaceAuto` or `FullAutonomy` (`INV-ADE-02`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    /// Reverts ONLY the working-tree file modifications produced by this specific turn.
    ///
    /// Safety invariant: MUST NEVER rewrite, reset, or drop Git commits or alter Git history.
    RevertTurnCheckpoint {
        session_id: SessionId,
        turn_id: TurnId,
    },
    CompactSessionContext {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focus_hint: Option<String>,
    },

    // Wave 3 D29-8: Built-in workspace IDE safe file write RPC
    /// Writes bounded UTF-8 content (max 48 KiB body) to a file inside a bound workspace root
    /// with optional SHA-256 CAS guard, scoped to an active session.
    ///
    /// Security & containment contract:
    /// - `session_id` is mandatory (non-optional); missing `session_id` is rejected during
    ///   deserialization.
    /// - `rel_path` MUST NOT be an absolute path, MUST NOT contain `..` traversal segments,
    ///   and MUST NOT escape the bound workspace root; `hex-daemon` enforces `session_id` +
    ///   `scope_id` validation, 48 KiB UTF-8 body cap, and `O_NOFOLLOW` live symlink isolation.
    /// - Hard-isolated from `TurnCheckpoint`: NEVER carries checkpoint or turn attribution fields.
    WriteWorkspaceFile {
        session_id: SessionId,
        scope_id: WorkspaceScopeId,
        rel_path: String,
        content_utf8: String,
        expected_sha256: Option<Sha256Hex>,
    },

    // Wave 3.2A: Session metadata, 4-tier permission mode, handoff, inline tool approval,
    // context policy, avatars & image-gen slot, global settings, and MCP/Skill/Memory CRUD
    UpdateSessionMeta {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        archived: Option<bool>,
    },
    /// Updates a session's progressive autonomy tier.
    ///
    /// Security boundary (fail-closed): escalating to `SessionPermissionMode::WorkspaceAuto`
    /// or `SessionPermissionMode::FullAutonomy` REQUIRES a host-minted `host_approval_receipt_id`.
    /// De-escalating to `ReadOnlyPlan` or `ControlledApproval` may omit `host_approval_receipt_id`.
    SetSessionPermissionMode {
        session_id: SessionId,
        mode: SessionPermissionMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    HandoffSession {
        command_id: CommandId,
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focus_hint: Option<String>,
    },
    /// Sole settlement command for interactive harness tool approvals (D36-3).
    ///
    /// Security contract:
    /// - `ResolveNeedsYou` MUST reject `NeedsYouDetail::ToolApproval`; all tool approval
    ///   resolutions flow exclusively through `ResolveToolApproval`.
    /// - Any `ToolApprovalResolution::ApprovedSession` and any `ToolApprovalResolution::ApprovedOnce`
    ///   where `requires_host_approval_receipt == true` MUST supply a host-minted
    ///   `host_approval_receipt_id`.
    ResolveToolApproval {
        session_id: SessionId,
        approval_id: ToolApprovalId,
        resolution: ToolApprovalResolution,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    /// Updates session-level D32 context compaction threshold (`50..=90`) and working token budget.
    SetContextPolicy {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_compact_threshold_pct: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_budget_tokens: Option<SafeU64>,
    },
    /// Uploads a Bot or Group avatar exclusively via a host-minted `AttachmentToken`
    /// (`AttachmentPurpose::AvatarUpload`, `<= MAX_AVATAR_TOTAL_BYTES`). Inline base64 upload
    /// bypasses are strictly forbidden.
    UploadAvatar {
        target: AvatarTarget,
        attachment_token: AttachmentToken,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crop: Option<AvatarCrop>,
    },
    DeleteAvatar {
        target: AvatarTarget,
    },
    /// Configures or clears the dedicated AI image generation slot.
    ///
    /// Security & correctness boundary: image generation MUST NOT fall back to general chat
    /// models; when unset (`None`), `GenerateAvatar` MUST fail closed.
    SetImageGenerationRoute {
        command_id: CommandId,
        route: Option<ModelRoute>,
    },
    /// Generates a new avatar via the dedicated `image_generation_route` (fail-closed if unset).
    GenerateAvatar {
        command_id: CommandId,
        target: AvatarTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
    },
    /// Applies an incremental patch to global daemon-persisted [`AppSettings`].
    ///
    /// Security boundary (fail-closed): any patch that raises `default_autonomy_tier >= L2` or
    /// disables `require_hook_sha256_verification` or `anti_poisoning_guard_enabled` REQUIRES a
    /// host-minted `host_approval_receipt_id`. Ordinary non-security preferences may omit it.
    UpdateAppSettings {
        patch: AppSettingsPatch,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    /// Registers a centrally multiplexed MCP server slot (zero plaintext secrets; bind via `secret_refs`).
    ///
    /// Security boundary (fail-closed): registering a new MCP server ALWAYS requires a host-minted
    /// `host_approval_receipt_id`.
    AddMcpServer {
        name: String,
        transport: McpServerTransportSpec,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
        #[serde(default)]
        shared_across_sessions: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idle_timeout_ms: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_rss_bytes: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        secret_refs: Vec<SecretRefDescriptor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    RemoveMcpServer {
        server_id: McpServerId,
    },
    /// Creates a new declarative skill manifest.
    ///
    /// Security boundary (fail-closed): creating a skill ALWAYS requires a host-minted
    /// `host_approval_receipt_id`.
    CreateSkill {
        name: String,
        trigger_description: String,
        scope: SkillScope,
        body_markdown: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slash_command: Option<SlashCommandSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifecycle_hook: Option<LifecycleHookSpecSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    DedupeMemories {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_id: Option<BotId>,
        #[serde(default)]
        dry_run: bool,
    },

    // Wave 3.2B-1: Collaborative group task board & deep session management
    CreateGroupTask {
        group_id: GroupId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        title: String,
        #[serde(default)]
        done_means: String,
        #[serde(default)]
        status: GroupTaskStatus,
        #[serde(default)]
        priority: GroupTaskPriority,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_bot_id: Option<BotId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        linked_turn_id: Option<TurnId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        linked_rel_paths: Vec<String>,
    },
    UpdateGroupTask {
        task_id: GroupTaskId,
        expected_rev: SafeU64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        done_means: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<GroupTaskStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        priority: Option<GroupTaskPriority>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_bot_id: Option<OptionalStringPatch>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        linked_turn_id: Option<OptionalStringPatch>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        linked_rel_paths: Option<Vec<String>>,
        /// Optional human-supplied force-close override reason audited into `group_task_comments` (P1-5).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        force_reason: Option<String>,
        /// One-use native confirmation required only for a force-close.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    /// Appends a user comment to a collaborative task (server-side author is always `User`).
    AddGroupTaskComment {
        task_id: GroupTaskId,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_comment_id: Option<GroupTaskCommentId>,
    },
    DeleteGroupTask {
        task_id: GroupTaskId,
        expected_rev: SafeU64,
    },
    /// Losslessly forks a canonical session up to `up_to_seq` into a fresh child session.
    ///
    /// Security boundary: permission mode is capped at `min(source.permission_mode, ControlledApproval)`.
    ForkSession {
        command_id: CommandId,
        source_session_id: SessionId,
        up_to_seq: SafeU64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// Atomically branches before `target_user_seq` (preserving immutable history) and dispatches
    /// a fresh turn with `new_text` through the standard guarded execution pipeline.
    EditAndRegenerate {
        command_id: CommandId,
        session_id: SessionId,
        target_user_seq: SafeU64,
        new_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_target: Option<ReplyTarget>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mentions: Vec<BotId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachment_tokens: Vec<AttachmentToken>,
    },
    /// Idempotently retries only failed or cancelled member turns for the latest user entry.
    RetryLastTurn {
        command_id: CommandId,
        session_id: SessionId,
    },
    /// Permanently removes a non-running session while preserving immutable spend and canonical ledgers.
    DeleteSession {
        session_id: SessionId,
    },

    // Wave 3.3A: Live turn steering & single-hunk CAS revert (outer envelope carries request correlation)
    /// Injects live steering text (and optional host-staged attachment tokens) into an active turn.
    SteerTurn {
        session_id: SessionId,
        turn_id: TurnId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachment_tokens: Vec<AttachmentToken>,
    },
    /// Reverts a single diff hunk of a file modified by `turn_id` guarded by CAS `expected_sha256`.
    RevertTurnHunk {
        session_id: SessionId,
        turn_id: TurnId,
        rel_path: String,
        hunk_index: u32,
        expected_sha256: Sha256Hex,
    },

    // Wave 3.3B (2D): Idempotent upsert/clear of daemon SQLite per-session composer draft
    SaveSessionDraft {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        queued_messages: Vec<crate::PersistedQueuedMessage>,
        session_id: SessionId,
        text: String,
        /// Newly staged one-time tokens from host private media upload (`AssetStore`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachment_tokens: Vec<AttachmentToken>,
        /// Previously persisted `attachment_id`s already owned by THIS session's draft that remain kept.
        /// Daemon rejects any hash not already recorded on this session's draft (anti-oracle invariant).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        retained_attachment_ids: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stashed_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_revision: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_id: Option<String>,
    },

    // Wave 3.4A: Hot-upgrade control, UI resume persistence, whitelisted storage cleanup,
    // zero-secret config backup apply, read-only ecosystem import, and slash command expansion
    SaveUiResumeState {
        state: UiResumeState,
    },
    StartAppUpdateDownload {
        target_version: String,
        expected_sha256: Sha256Hex,
    },
    CancelAppUpdate,
    /// Prepares atomic SQLite+WAL+SHM snapshot and `TrialPrepared` state before desktop app swap.
    ///
    /// Security boundary (fail-closed): ALWAYS requires a host-minted `host_approval_receipt_id`.
    PrepareAppUpdateRestart {
        target_version: String,
        expected_sha256: Sha256Hex,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    CleanStorage {
        targets: Vec<StorageCleanupTarget>,
    },
    /// Applies a validated zero-secret configuration backup snapshot.
    ///
    /// Security boundary (fail-closed): requires a host-minted `host_approval_receipt_id` when
    /// `PreviewConfigBackupImport` reports `requires_host_approval == true` or `ReplaceSettings`.
    ApplyConfigBackupImport {
        payload_json: String,
        mode: ConfigImportMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    /// Imports selected redacted items from an external ecosystem into Hexagon.
    ///
    /// Security boundary (fail-closed): requires a host-minted `host_approval_receipt_id` when
    /// importing MCP servers or overwriting conflicts.
    ApplyEcosystemImport {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
        selected_item_ids: Vec<String>,
        #[serde(default)]
        overwrite_conflicts: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    ExpandSlashCommand {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot_id: Option<BotId>,
        command: String,
        #[serde(default)]
        raw_arguments: String,
    },

    // Wave 3.4B: Dual-track voice STT model lifecycle & volatile VoiceAudio transcription
    StartSttModelDownload {
        engine_id: SttEngineId,
    },
    CancelSttModelDownload {
        engine_id: SttEngineId,
    },
    DeleteSttModel {
        engine_id: SttEngineId,
    },
    TranscribeVoice {
        audio_token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
        engine_id: SttEngineId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language_hint: Option<String>,
        #[serde(default)]
        ai_polish: bool,
    },
    CancelVoiceTranscription {
        audio_token: String,
    },

    // ADE-CORE-P0: GitHub PR/CI closure, 2 MiB three-phase chunked IDE writes, and managed dev server control
    /// Creates a GitHub pull request from a bound worktree after explicit human approval (`P0-8`).
    ///
    /// Security boundary (fail-closed): ALWAYS requires a host-minted `host_approval_receipt_id`.
    /// Renderer callers MUST NOT supply a receipt directly; forged receipts are rejected fail-closed.
    CreateGitHubPullRequest {
        workspace_scope_id: WorkspaceScopeId,
        worktree_id: WorktreeId,
        title: String,
        body: String,
        base_branch: String,
        draft: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    /// Registers a bounded CI watch on a GitHub pull request (`auto_fix_max_attempts <= 2`, `P0-8`, `INV-ADE-28`).
    WatchGitHubPullRequest {
        session_id: SessionId,
        account_scope: ScmAccountScope,
        repository: String,
        pr_number: SafeU64,
        auto_fix_max_attempts: u8,
    },
    /// Phase 1 of three-phase chunked IDE write (`total_bytes <= 2,097,152 B`, `P0-10`, `INV-ADE-26`).
    BeginWorkspaceFileWrite {
        session_id: SessionId,
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        total_bytes: SafeU64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_sha256: Option<Sha256Hex>,
    },
    /// Phase 2 of three-phase chunked IDE write (Base64 chunk representing `1..=32,768` raw bytes, frame `<= 65,536 B`, `P0-10`, `INV-ADE-26`).
    AppendWorkspaceFileChunk {
        session_id: SessionId,
        upload_id: WorkspaceUploadId,
        offset_bytes: SafeU64,
        chunk_base64: String,
    },
    /// Phase 3 of three-phase chunked IDE write: verifies full SHA-256 & optional CAS baseline before atomic replace (`P0-10`, `INV-ADE-26`).
    CommitWorkspaceFileWrite {
        session_id: SessionId,
        upload_id: WorkspaceUploadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_sha256: Option<Sha256Hex>,
        content_sha256: Sha256Hex,
    },
    /// Starts a session-scoped managed background dev server bound to a `RunRef` process group (`P0-3`, `INV-ADE-09`).
    StartManagedProcess {
        session_id: SessionId,
        workspace_scope_id: WorkspaceScopeId,
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ready_pattern: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port_hint: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd_rel: Option<String>,
    },
    /// Stops a session-owned managed background dev server after re-verifying `session_id` + `RunRef` ownership (`P0-3`, `INV-ADE-09`).
    StopManagedProcess {
        session_id: SessionId,
        proc_id: ManagedProcessId,
    },

    // Wave 3.5: AI virtual employee hiring, orthogonal PersonaOverlay & speech synthesis controls
    StartHiringSession {
        role_intent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_group_id: Option<GroupId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preferred_backend_id: Option<BackendId>,
    },
    SendInterviewTurn {
        hiring_id: HiringId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voice_audio_token: Option<String>,
        #[serde(default)]
        speak_reply: bool,
    },
    SwapHiringCandidate {
        hiring_id: HiringId,
        #[serde(default)]
        negative_tags: Vec<CandidateRejectTag>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    RequestHiringPeerReview {
        hiring_id: HiringId,
        reviewer_bot_ids: Vec<BotId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focus_question: Option<String>,
    },
    ExtendHiringOffer {
        command_id: CommandId,
        hiring_id: HiringId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        work_soul_override: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persona: Option<PersonaOverlay>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_group_id: Option<GroupId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback_chain_id: Option<FallbackChainId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capability_overrides: Vec<CapabilityOverride>,
        #[serde(default)]
        import_interview_summary: bool,
    },
    CancelHiringSession {
        hiring_id: HiringId,
        reason: HiringCancelReason,
    },
    UpdateBotPersona {
        bot_id: BotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_persona_rev: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persona: Option<PersonaOverlay>,
    },
    // Prepares a short-lived Keychain enrollment challenge for a speech provider (zero plaintext).
    PrepareSpeechCredential {
        provider: SpeechCredentialProvider,
    },
    // Persists non-secret speech preferences and optionally binds a single-use `CredentialReceiptId`.
    SaveSpeechConfig {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        receipt_id: Option<CredentialReceiptId>,
        patch: SpeechConfigPatch,
    },
    // Probes an STT or TTS speech route (`15s` probe bucket) with paired `(tts_resource_id, speaker_id)`.
    TestSpeechRoute {
        kind: SpeechRouteTestKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tts_resource_id: Option<DoubaoTtsResourceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speaker_id: Option<String>,
    },
    // Cancels in-flight server-side TTS synthesis for `(session_id, utterance_seq)` (`10s` control bucket).
    CancelVoiceSynthesis {
        session_id: String,
        utterance_seq: SafeU64,
    },
    // Remove the stored OS Keychain credential for a speech provider (idempotent).
    DeleteSpeechCredential {
        provider: SpeechCredentialProvider,
    },

    // Demo v3.8 / ADE-CORE-P1A: Working-Tree Git & Directory Tree CRUD Commands
    StageGitPaths {
        workspace_scope_id: WorkspaceScopeId,
        rel_paths: Vec<String>,
    },
    UnstageGitPaths {
        workspace_scope_id: WorkspaceScopeId,
        rel_paths: Vec<String>,
    },
    ApplyGitHunkIndex {
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        hunk_patch: String,
        #[serde(default)]
        reverse: bool,
        expected_file_sha256: Sha256Hex,
    },
    /// Destructively discards working-tree changes; daemon requires host-minted `Some(receipt)`.
    DiscardGitWorkingPaths {
        workspace_scope_id: WorkspaceScopeId,
        rel_paths: Vec<String>,
        #[serde(default)]
        include_untracked: bool,
        #[serde(default)]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    CreateGitCommit {
        workspace_scope_id: WorkspaceScopeId,
        message: String,
        #[serde(default)]
        amend: bool,
        #[serde(default)]
        skip_hooks: bool,
        #[serde(default)]
        hook_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    RunGitStashOp {
        workspace_scope_id: WorkspaceScopeId,
        stash_op: GitStashOp,
    },
    RunGitSyncOp {
        workspace_scope_id: WorkspaceScopeId,
        sync_op: GitSyncOp,
        #[serde(default)]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    DraftGitCommitIntent {
        workspace_scope_id: WorkspaceScopeId,
    },
    /// Non-destructive branch switch (`INV-V38-GIT-01`: NEVER supports `--force`).
    SwitchGitBranch {
        session_id: SessionId,
        workspace_scope_id: WorkspaceScopeId,
        branch_name: String,
        #[serde(default)]
        stash_dirty: bool,
    },
    CreateGitBranch {
        session_id: SessionId,
        workspace_scope_id: WorkspaceScopeId,
        branch_name: String,
        #[serde(default)]
        start_point: Option<String>,
        #[serde(default)]
        checkout: bool,
    },
    CreateWorkspaceEntry {
        session_id: SessionId,
        scope_id: WorkspaceScopeId,
        rel_path: String,
        kind: WorkspaceEntryKind,
    },
    RenameWorkspaceEntry {
        session_id: SessionId,
        scope_id: WorkspaceScopeId,
        from_rel_path: String,
        to_rel_path: String,
    },

    // Demo v3.8 Wave 1B (item:692): Session × ContextEpoch lossless in-place session rotation
    RotateContextEpoch {
        command_id: CommandId,
        session_id: SessionId,
        scope: EpochRotationScope,
        #[serde(default)]
        inherit_mode: EpochInheritMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focus_hint: Option<String>,
        #[serde(default)]
        trigger_source: EpochTriggerSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        carry_over_prompt: Option<String>,
    },
    UndoEpochRotation {
        command_id: CommandId,
        session_id: SessionId,
        rotation_id: UuidV7,
    },
    UpdateEpochCapsule {
        session_id: SessionId,
        capsule_id: UuidV7,
        expected_revision: SafeU64,
        digest: EpochCapsuleDigest,
    },
    SetEpochPolicy {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        policy: EpochRotationPolicy,
    },
    ManageContextEpoch {
        session_id: SessionId,
        context_epoch_id: UuidV7,
        action: EpochManageAction,
    },

    // ADE-CORE-P1B/P1C + D61 Stage 1 Commands
    UpsertExternalMcpServer {
        input: McpServerDraftInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    DeleteExternalMcpServer {
        server_id: McpServerId,
    },
    #[serde(rename = "start_mcp_oauth")]
    StartMcpOAuth {
        server_id: McpServerId,
        #[serde(default)]
        redirect_uri: String,
        #[serde(default)]
        extra_scopes: Vec<String>,
    },
    #[serde(rename = "revoke_mcp_oauth")]
    RevokeMcpOAuth {
        server_id: McpServerId,
    },
    ApproveWorkspaceMcpConfig {
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        expected_sha256: Sha256Hex,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    UpsertUserHook {
        spec: UserToolHookSpec,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    DeleteUserHook {
        hook_id: String,
    },
    ApproveWorkspaceHookConfig {
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        expected_sha256: Sha256Hex,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    SynthesizeUserHookDraft {
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
    },
    SaveAskWizardDraft {
        wizard_id: UuidV7,
        answers: Vec<AskWizardDraftAnswer>,
    },
    SubmitAskWizard {
        wizard_id: UuidV7,
        answers: Vec<AskWizardDraftAnswer>,
    },
    CancelAskWizard {
        wizard_id: UuidV7,
    },
    AnswerQuestionBubble {
        bubble_id: UuidV7,
        bubble_epoch: SafeU64,
        answer_text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence_refs: Vec<WizardContextRef>,
    },
    DismissQuestionBubble {
        bubble_id: UuidV7,
        bubble_epoch: SafeU64,
    },
    SwitchToCliPty {
        session_id: SessionId,
        bot_id: BotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        manifest_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cols: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rows: Option<u16>,
    },
    ReconcileCliPtyExit {
        session_id: SessionId,
        lease_id: UuidV7,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
    UpsertCliAdapterManifest {
        manifest: CliAdapterManifest,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    DeleteCliAdapterManifest {
        manifest_id: String,
    },

    // ADE-CORE-P2 Wave P2-B Commands
    PickBrowserElement {
        session_id: SessionId,
        frame_id: FrameId,
        point: ImagePoint,
    },
    PreviewBrowserCssEdits {
        session_id: SessionId,
        expected_document_epoch: SafeU64,
        edits: Vec<CssStyleMutation>,
    },
    RevertBrowserCssEdits {
        session_id: SessionId,
        expected_document_epoch: SafeU64,
        target: CssRevertTarget,
    },
    SubmitVisualAnnotationBundle {
        session_id: SessionId,
        bundle: Box<MultiElementAnnotationBundle>,
        #[serde(default)]
        human_confirmed: bool,
    },
    WarmWorktreePool {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_slots: Option<u8>,
    },
    ReleaseWorktreePoolSlot {
        workspace_scope_id: WorkspaceScopeId,
        worktree_id: WorktreeId,
    },
    CloneRepository {
        clone_id: UuidV7,
        repository_url: String,
        parent_workspace_scope_id: WorkspaceScopeId,
        target_dir_name: String,
        #[serde(default)]
        shallow: bool,
    },
    UpsertWorkspaceSet {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set_id: Option<UuidV7>,
        display_name: String,
        primary_scope_id: WorkspaceScopeId,
        #[serde(default)]
        linked_roots: Vec<LinkedWorkspaceRoot>,
    },
    DeleteWorkspaceSet {
        set_id: UuidV7,
    },
    ApplyDoctorFix {
        fix_id: AllowlistedFixId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_scope_id: Option<WorkspaceScopeId>,
    },

    // ADE-CORE-P2 Wave P2-C Commands
    UpsertAccountProfile {
        profile: AccountProfileInput,
    },
    DeleteAccountProfile {
        account_id: String,
    },
    SwitchSessionAccount {
        session_id: SessionId,
        bot_id: BotId,
        target_account_id: String,
        #[serde(default)]
        use_shadow_draft: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
    DeleteSkill {
        name: String,
        scope: SkillScope,
    },
}

/// Acknowledgements returned on the `Command` channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CommandResponse {
    WorkspaceBound {
        scope: WorkspaceScope,
    },
    WorkspaceUnbound {
        workspace_scope_id: WorkspaceScopeId,
    },
    SessionCreated {
        session: SessionSummary,
    },
    WorkspaceUpdated {
        session_id: SessionId,
        workspace: WorkspaceScope,
        seq: SafeU64,
    },
    MessageAccepted {
        session_id: SessionId,
        user_entry_seq: SafeU64,
        dispatched_turn_ids: Vec<TurnId>,
    },
    TurnCancelAck {
        session_id: SessionId,
        turn_id: TurnId,
        cleanup: ProcessCleanupStatus,
    },
    TurnBackendSwitched {
        session_id: SessionId,
        bot_id: BotId,
        new_attempt_epoch: Option<SafeU64>,
        applied_policy: MidTurnSwitchPolicy,
    },
    BotSaved {
        bot: Bot,
    },
    BotDeleted {
        bot_id: BotId,
    },
    BotSoulUpdated {
        bot_id: BotId,
        soul: Soul,
    },
    BotSoulPolished {
        result: SoulPolishResult,
    },
    GroupSaved {
        group: Group,
    },
    GroupDeleted {
        group_id: GroupId,
    },
    FallbackChainSaved {
        chain: FallbackChain,
    },
    FallbackChainDeleted {
        chain_id: FallbackChainId,
    },
    ComposeDraftStarted {
        draft_id: DraftId,
    },
    ComposeDraftConfirmed {
        created_bots: Vec<Bot>,
        created_group: Option<Group>,
        started_session: Option<SessionSummary>,
    },
    ComposerDraftCancelled {
        draft_id: DraftId,
    },
    MemorySaved {
        entry: MemoryEntry,
    },
    MemoryDeleted {
        result: DeleteMemoryResult,
    },
    MemoryRestored {
        entry: MemoryEntry,
    },
    BackendsProbed {
        backends: Vec<AgentBackendStatus>,
        probed_at_ms: SafeU64,
    },
    BackendGuideResult {
        result: GuideResult,
    },
    BackendCredentialBound {
        backend_id: BackendId,
        credential_handle_id: CredentialHandleId,
    },
    CuaEmergencyStopped {
        ack: CuaEmergencyStopAck,
    },
    CuaControlAck {
        snapshot: CuaRunSnapshot,
    },
    CuaShortcutAcked {
        instance_epoch: SafeU64,
        request_id: String,
        registered: bool,
    },
    DebugLoggingUpdated {
        enabled: bool,
    },
    DebugBundleExported {
        archive_path: String,
        bytes: SafeU64,
        redacted: bool,
    },
    DebugLogsCleared {
        freed_bytes: SafeU64,
    },
    BrowserSessionOpened {
        session_id: SessionId,
        state: BrowserSessionLifecycleState,
        viewport: BrowserViewport,
    },
    BrowserSessionClosed {
        session_id: SessionId,
        state: BrowserSessionLifecycleState,
        cleanup: ProcessCleanupStatus,
    },
    BrowserNavigated {
        session_id: SessionId,
        viewport: BrowserViewport,
        outcome_unknown: bool,
    },
    BrowserScreencastUpdated {
        session_id: SessionId,
        active: bool,
    },
    BrowserFrameCaptured {
        frame: BrowserFrameSummary,
    },
    BrowserElementAnnotated {
        draft: Box<BrowserAnnotationDraft>,
    },
    BrowserInputDispatched {
        session_id: SessionId,
        frame_id: FrameId,
        dispatched: bool,
        outcome_unknown: bool,
    },
    WorktreeCreated {
        worktree: WorktreeSummary,
    },
    WorktreeSwitched {
        worktree: WorktreeSummary,
    },
    ActiveWorktreeSelected {
        workspace_scope_id: WorkspaceScopeId,
        worktree: WorktreeSummary,
    },
    WorktreeReclaimed {
        worktree_id: WorktreeId,
        outcome: WorktreeReclaimOutcome,
    },
    ScmHookPlanPrepared {
        plan: HookApprovalRequestSummary,
        requires_human_approval: bool,
    },
    ScmHookExecuted {
        outcome: HookExecutionOutcome,
    },
    McpServerUpdated {
        server: McpServerSummary,
    },
    BotSkillBindingUpdated {
        binding: SkillBindingSummary,
    },
    PtySessionStarted {
        pty: PtySessionSummary,
    },
    PtyInputAccepted {
        pty_session_id: PtySessionId,
        accepted_bytes: SafeU64,
        lane: PtyInputLane,
    },
    PtySessionResized {
        pty_session_id: PtySessionId,
        dimensions: PtyDimensions,
    },
    PtySessionTerminated {
        pty_session_id: PtySessionId,
        cleanup: ProcessCleanupStatus,
    },
    RecoveryCheckpointResolved {
        entry: RecoveryCheckpointSummary,
        applied_decision: RecoveryHumanDecision,
    },

    // Wave 3 Command Responses
    ServicePrepared {
        prepared: PreparedServiceDraft,
    },
    CredentialEnrollmentStarted {
        challenge: CredentialEnrollmentChallenge,
    },
    ServiceSaved {
        service: ServiceView,
    },
    ServiceDeleted {
        service_id: ServiceId,
    },
    ServiceTested {
        result: ServiceProbeResult,
    },
    BackgroundUtilityRouteUpdated {
        service_id: Option<ServiceId>,
        model_id: Option<String>,
    },
    TurnModelSelected {
        resolution: Box<ResolvedModelSelection>,
        handoff: Option<Box<HandoffCapsule>>,
    },
    KeepAwakeUpdated {
        state: KeepAwakeState,
    },
    BackendUpdatePrepared {
        plan: BackendUpdatePlan,
    },
    BackendUpdateConfirmed {
        plan_id: BackendUpdatePlanId,
        backend_id: BackendId,
        started_at_ms: SafeU64,
    },
    ProjectAdded {
        project: ProjectEntry,
    },
    ProjectUpdated {
        project: ProjectEntry,
    },
    ProjectRemoved {
        project_id: ProjectId,
    },
    ConnectorAuthPrepared {
        plan: ConnectorAuthPlan,
    },
    ConnectorAuthCompleted {
        connector: ConnectorView,
    },
    ConnectorDisconnected {
        connector_id: ConnectorId,
    },
    LookAroundConfigUpdated {
        bot_id: BotId,
        config: LookAroundConfig,
    },
    LookAroundTriggered {
        bot_id: BotId,
        run_ref_id: String,
        started_at_ms: SafeU64,
    },
    LookAroundSuggestionDispatched {
        suggestion_id: LookAroundSuggestionId,
        session_id: SessionId,
        turn_id: Option<TurnId>,
    },
    NeedsYouResolved {
        receipt: NeedsYouResolutionReceipt,
    },
    ProposedPlanReviewed {
        plan: ProposedPlanCard,
    },
    TurnCheckpointReverted {
        session_id: SessionId,
        turn_id: TurnId,
        reverted_files: Vec<String>,
        reverted_at_ms: SafeU64,
    },
    SessionContextCompacted {
        session_id: SessionId,
        before: ContextUsage,
        after: ContextUsage,
        compacted_at_ms: SafeU64,
    },
    WorkspaceFileWritten {
        result: WorkspaceFileWriteResult,
    },

    // Wave 3.2A Command Responses
    SessionMetaUpdated {
        summary: SessionSummary,
    },
    SessionPermissionModeUpdated {
        session_id: SessionId,
        mode: SessionPermissionMode,
    },
    SessionHandedOff {
        summary: SessionSummary,
        capsule: Box<HandoffCapsule>,
    },
    ToolApprovalResolved {
        session_id: SessionId,
        approval_id: ToolApprovalId,
        resolution: ToolApprovalResolution,
        resolved_at_ms: SafeU64,
    },
    ContextPolicyUpdated {
        session_id: SessionId,
        auto_compact_threshold_pct: Option<u8>,
        working_budget_tokens: Option<SafeU64>,
    },
    AvatarUpdated {
        target: AvatarTarget,
        avatar: AvatarSpec,
    },
    AvatarDeleted {
        target: AvatarTarget,
    },
    ImageGenerationRouteUpdated {
        route: Option<ModelRoute>,
    },
    AppSettingsUpdated {
        settings: AppSettings,
    },
    McpServerAdded {
        server: McpServerSummary,
    },
    McpServerRemoved {
        server_id: McpServerId,
    },
    SkillCreated {
        skill: SkillManifestSummary,
    },
    MemoriesDeduped {
        removed_count: u32,
        merged_count: u32,
        dry_run: bool,
    },

    // Wave 3.2B-1 Command Responses
    GroupTaskSaved {
        task: GroupTask,
    },
    GroupTaskCommentAdded {
        comment: GroupTaskComment,
        task_rev: SafeU64,
    },
    GroupTaskDeleted {
        task_id: GroupTaskId,
    },
    SessionForked {
        session: SessionSummary,
        source_session_id: SessionId,
        forked_at_seq: SafeU64,
    },
    SessionEditedAndRegenerated {
        branch_session: SessionSummary,
        source_session_id: SessionId,
        branched_before_seq: SafeU64,
        user_entry_seq: SafeU64,
        dispatched_turn_ids: Vec<TurnId>,
    },
    LastTurnRetried {
        session_id: SessionId,
        user_entry_seq: SafeU64,
        dispatched_turn_ids: Vec<TurnId>,
    },
    SessionDeleted {
        session_id: SessionId,
    },

    // Wave 3.3A Command Responses
    TurnSteered {
        session_id: SessionId,
        turn_id: TurnId,
        disposition: SteerDisposition,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        steer_seq: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    TurnHunkReverted {
        session_id: SessionId,
        turn_id: TurnId,
        rel_path: String,
        hunk_index: u32,
        new_sha256: Sha256Hex,
        reverted_at_ms: SafeU64,
    },

    // Wave 3.3B Command Responses
    SessionDraftSaved {
        session_id: SessionId,
        updated_at_ms: SafeU64,
        attachment_count: u32,
        /// `true` when empty text + empty stashed_text + 0 attachments deleted the SQLite draft row.
        #[serde(default)]
        cleared: bool,
        #[serde(default)]
        revision: SafeU64,
        #[serde(default)]
        writer_window_id: String,
    },
    SessionDraftConflict {
        conflict: DraftConflict,
    },

    // Wave 3.4A Command Responses
    UiResumeStateSaved {
        updated_at_ms: SafeU64,
    },
    AppUpdateDownloadStarted {
        target_version: String,
    },
    AppUpdateCancelled {
        status: UpgradeStatusSnapshot,
    },
    AppUpdateRestartPrepared {
        target_version: String,
        binary_digest: Sha256Hex,
        snapshot_precheck: UpgradeSnapshotPrecheckSummary,
    },
    StorageCleaned {
        freed_bytes: SafeU64,
        removed_files: u32,
        summary: StorageSummary,
    },
    ConfigBackupImported {
        applied_settings: bool,
        bots_imported: u32,
        groups_imported: u32,
        services_imported: u32,
    },
    EcosystemImported {
        imported_count: u32,
        skipped_count: u32,
        pending_keychain_bindings: Vec<String>,
    },
    SlashCommandExpanded {
        expanded_prompt: String,
        command: String,
        content_digest: Sha256Hex,
    },

    // Wave 3.4B Command Responses
    SttModelDownloadStarted {
        engine_id: SttEngineId,
    },
    SttModelDownloadCancelled {
        engine_id: SttEngineId,
    },
    SttModelDeleted {
        engine_id: SttEngineId,
        freed_bytes: SafeU64,
    },
    VoiceTranscribed {
        result: VoiceTranscriptionResult,
    },
    VoiceTranscriptionCancelled,

    // ADE-CORE-P0 Command Responses
    GitHubPullRequestCreated {
        workspace_scope_id: WorkspaceScopeId,
        worktree_id: WorktreeId,
        repository: String,
        pr_number: SafeU64,
        url: String,
        head_ref: String,
        base_ref: String,
        draft: bool,
        created_at_ms: SafeU64,
    },
    GitHubPullRequestWatched {
        session_id: SessionId,
        account_scope: ScmAccountScope,
        repository: String,
        pr_number: SafeU64,
        auto_fix_max_attempts: u8,
        watch_generation: SafeU64,
        watched_at_ms: SafeU64,
    },
    WorkspaceFileWriteBegun {
        upload_id: WorkspaceUploadId,
        max_chunk_bytes: u32,
        expires_at_ms: SafeU64,
    },
    WorkspaceFileChunkAppended {
        upload_id: WorkspaceUploadId,
        received_bytes: SafeU64,
    },
    WorkspaceFileWriteCommitted {
        rel_path: String,
        sha256: Sha256Hex,
        bytes_written: SafeU64,
    },
    ManagedProcessStarted {
        process: ManagedProcessSummary,
        initial_log: String,
        ready: bool,
    },
    ManagedProcessStopped {
        session_id: SessionId,
        proc_id: ManagedProcessId,
        cleanup: ProcessCleanupStatus,
        stopped_at_ms: SafeU64,
    },

    // Wave 3.5 Command Responses
    HiringSessionUpdated {
        session: Box<HiringSessionView>,
    },
    InterviewTurnAccepted {
        hiring_id: HiringId,
        turn_id: TurnId,
        utterance_seq: SafeU64,
    },
    HiringPeerReviewStarted {
        hiring_id: HiringId,
        reviewer_count: u8,
    },
    HiringOfferAccepted {
        bot: Bot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<Group>,
    },
    HiringSessionClosed {
        hiring_id: HiringId,
        reason: HiringCancelReason,
    },
    BotUpdated {
        bot: Bot,
    },
    SpeechCredentialPrepared {
        challenge: SpeechCredentialChallenge,
    },
    SpeechConfigSaved {
        config: SpeechConfigView,
    },
    SpeechRouteTested {
        result: SpeechRouteProbeResult,
    },
    VoiceSynthesisCancelled {
        session_id: String,
        utterance_seq: SafeU64,
    },
    // Speech credential removed; returns updated redacted speech configuration view.
    SpeechCredentialDeleted {
        config: SpeechConfigView,
    },

    // Demo v3.8 / ADE-CORE-P1A Command Responses
    GitPathsStaged {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        affected_paths: Vec<String>,
    },
    GitPathsUnstaged {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        affected_paths: Vec<String>,
    },
    GitHunkIndexApplied {
        workspace_scope_id: WorkspaceScopeId,
        rel_path: String,
        #[serde(default)]
        reverse: bool,
        new_file_sha256: Sha256Hex,
    },
    GitWorkingPathsDiscarded {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        discarded_paths: Vec<String>,
    },
    GitCommitCreated {
        workspace_scope_id: WorkspaceScopeId,
        commit: GitCommitEntry,
    },
    GitStashOpCompleted {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stash_ref: Option<String>,
        #[serde(default)]
        remaining_count: u32,
    },
    GitSyncOpCompleted {
        workspace_scope_id: WorkspaceScopeId,
        sync_op: GitSyncOp,
        #[serde(default)]
        summary: String,
        #[serde(default)]
        completed_at_ms: SafeU64,
    },
    GitCommitIntentDrafted {
        draft: GitCommitDraft,
    },
    GitBranchSwitched {
        result: GitBranchSwitchResult,
    },
    GitBranchCreated {
        workspace_scope_id: WorkspaceScopeId,
        branch: GitBranchEntry,
        #[serde(default)]
        checked_out: bool,
    },
    WorkspaceEntryCreated {
        scope_id: WorkspaceScopeId,
        rel_path: String,
        kind: WorkspaceEntryKind,
    },
    WorkspaceEntryRenamed {
        scope_id: WorkspaceScopeId,
        from_rel_path: String,
        to_rel_path: String,
    },

    // Demo v3.8 Wave 1B (item:692): Session × ContextEpoch lossless in-place session rotation
    ContextEpochRotated {
        rotation_id: UuidV7,
        session_id: SessionId,
        divider_seq: SafeU64,
        #[serde(default)]
        active_epochs: Vec<BotContextEpochSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens_before: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens_after: Option<SafeU64>,
    },
    ContextEpochReverted {
        session_id: SessionId,
        rotation_id: UuidV7,
        #[serde(default)]
        restored_epochs: Vec<BotContextEpochSummary>,
        #[serde(default)]
        native_resume_status: String,
    },
    EpochCapsuleUpdated {
        capsule: EpochCapsuleView,
    },
    EpochPolicyUpdated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        policy: EpochRotationPolicy,
    },
    ContextEpochManaged {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_epoch: Option<BotContextEpochSummary>,
    },

    // ADE-CORE-P1B/P1C + D61 Stage 1 Command Responses
    ExternalMcpServerSaved {
        server: McpServerConfig,
    },
    ExternalMcpServerDeleted {
        server_id: McpServerId,
    },
    #[serde(rename = "mcp_oauth_started")]
    McpOAuthStarted {
        result: McpOAuthStartResult,
    },
    #[serde(rename = "mcp_oauth_revoked")]
    McpOAuthRevoked {
        server_id: McpServerId,
        revocation_epoch: SafeU64,
    },
    WorkspaceMcpConfigApproved {
        approval: McpWorkspaceApproval,
    },
    UserHookSaved {
        spec: UserToolHookSpec,
    },
    UserHookDeleted {
        hook_id: String,
    },
    WorkspaceHookConfigApproved {
        approval: HookWorkspaceApproval,
    },
    UserHookDraftSynthesized {
        result: Box<UserHookDraftSynthesisResult>,
    },
    AskWizardUpdated {
        wizard: Box<AskWizardView>,
    },
    QuestionBubbleUpdated {
        bubble: Box<QuestionBubbleView>,
    },
    CliPtySwitched {
        lease: Box<CliInteropLeaseView>,
    },
    CliPtyExitReconciled {
        lease: Box<CliInteropLeaseView>,
        summary: CliInteropReconcileSummary,
    },
    CliAdapterManifestSaved {
        manifest: CliAdapterManifest,
    },
    CliAdapterManifestDeleted {
        manifest_id: String,
    },

    // ADE-CORE-P2 Wave P2-B Command Responses
    BrowserElementPicked {
        session_id: SessionId,
        element: Box<PickedElement>,
    },
    BrowserCssEditsPreviewed {
        session_id: SessionId,
        patch: CssDiffPatch,
    },
    BrowserCssEditsReverted {
        session_id: SessionId,
        document_epoch: SafeU64,
    },
    VisualAnnotationBundleAccepted {
        session_id: SessionId,
        document_epoch: SafeU64,
        element_count: u8,
    },
    WorktreePoolWarmed {
        workspace_scope_id: WorkspaceScopeId,
        #[serde(default)]
        slots: Vec<WorktreePoolSlotView>,
        #[serde(default)]
        low_disk_paused: bool,
    },
    WorktreePoolSlotReleased {
        workspace_scope_id: WorkspaceScopeId,
        worktree_id: WorktreeId,
        #[serde(default)]
        reused: bool,
    },
    RepositoryCloneStarted {
        clone_id: UuidV7,
        #[serde(default)]
        accepted_at_ms: SafeU64,
    },
    WorkspaceSetSaved {
        set: WorkspaceSetView,
    },
    WorkspaceSetDeleted {
        set_id: UuidV7,
    },
    DoctorFixApplied {
        fix_id: AllowlistedFixId,
        #[serde(default)]
        applied: bool,
        #[serde(default)]
        summary: String,
    },

    // ADE-CORE-P2 Wave P2-C Command Responses
    AccountProfileSaved {
        profile: AccountProfileView,
    },
    AccountProfileDeleted {
        account_id: String,
    },
    SessionAccountSwitched {
        session_id: SessionId,
        bot_id: BotId,
        account_id: String,
        #[serde(default)]
        new_epoch_no: u32,
        #[serde(default)]
        used_shadow_draft: bool,
    },
    SkillDeleted {
        name: String,
        scope: SkillScope,
    },
}

/// Delivery semantics for a [`StreamTopic`], preventing silent frame drops on desync.
///
/// - [`Self::Snapshot`]: state-oriented topics (`UsageMicroCard`, `CuaGlobalStatus`,
///   `BackendStatus`, `CuaStatus`) use zero-change zero-push delivery and coalesce to the
///   latest authoritative snapshot.
/// - [`Self::AppendOnlyLog`]: strictly incremental log topics (`SessionTimeline`,
///   `ComposeDraft`) preserve every ordered delta and emit [`ServerFrame::ResyncRequired`]
///   whenever `since_seq` cannot be served contiguously.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum StreamDeliveryMode {
    Snapshot,
    AppendOnlyLog,
}

/// Subscription topics for the `Stream` channel with incremental `since_seq` resume support.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamTopic {
    SessionTimeline {
        session_id: SessionId,
    },
    ComposeDraft {
        draft_id: DraftId,
    },
    BackendStatus,
    UsageMicroCard,
    CuaStatus {
        session_id: Option<SessionId>,
    },
    CuaGlobalStatus,
    BrowserStatus {
        session_id: SessionId,
    },
    PtyOutput {
        pty_session_id: PtySessionId,
    },
    ServiceEvents,
    ModelSelection {
        session_id: SessionId,
    },
    QuotaWindows {
        backend_id: Option<BackendId>,
    },
    KeepAwake,
    BackendUpdate {
        plan_id: BackendUpdatePlanId,
    },
    GroupTasks {
        #[serde(default)]
        group_id: Option<GroupId>,
    },
    AppUpdate,
    SttModelDownload,
    ActiveRuns,
    Hiring {
        hiring_id: HiringId,
    },
    WorkspaceDiagnostics {
        workspace_scope_id: WorkspaceScopeId,
    },
}

impl StreamTopic {
    /// Returns whether this topic uses snapshot delivery (zero-change zero-push) or
    /// strict append-only incremental log delivery.
    #[must_use]
    pub const fn delivery_mode(&self) -> StreamDeliveryMode {
        match self {
            Self::SessionTimeline { .. }
            | Self::ComposeDraft { .. }
            | Self::PtyOutput { .. }
            | Self::BackendUpdate { .. }
            | Self::GroupTasks { .. }
            | Self::Hiring { .. } => StreamDeliveryMode::AppendOnlyLog,
            Self::BackendStatus
            | Self::UsageMicroCard
            | Self::CuaStatus { .. }
            | Self::CuaGlobalStatus
            | Self::BrowserStatus { .. }
            | Self::ServiceEvents
            | Self::ModelSelection { .. }
            | Self::QuotaWindows { .. }
            | Self::KeepAwake
            | Self::AppUpdate
            | Self::SttModelDownload
            | Self::ActiveRuns
            | Self::WorkspaceDiagnostics { .. } => StreamDeliveryMode::Snapshot,
        }
    }
}

/// Typed event payload pushed by the server on an active stream subscription.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "channel", rename_all = "snake_case")]
pub enum StreamPayload {
    SessionDelta {
        delta: StreamDeltaEvent,
    },
    ComposeDraft {
        event: ComposeDraftStreamEvent,
    },
    BackendUpdated {
        backend: Box<AgentBackendStatus>,
    },
    UsageMicroCard {
        tick: UsageMicroCardTick,
    },
    CuaUpdated {
        snapshot: CuaRunSnapshot,
    },
    CuaGlobalStatus {
        snapshot: CuaGlobalSnapshot,
    },
    BrowserStatus {
        event: BrowserStatusEvent,
    },
    PtyOutput {
        event: PtyStreamEvent,
    },
    ServiceChanged {
        event: ServiceChangedEvent,
    },
    ModelSelectionResolved {
        selection: Box<ResolvedModelSelection>,
        handoff: Option<Box<HandoffCapsule>>,
    },
    QuotaWindowsChanged {
        backend_id: Option<BackendId>,
        windows: Vec<QuotaWindow>,
        observed_at_ms: SafeU64,
    },
    KeepAwakeChanged {
        state: KeepAwakeState,
    },
    BackendUpdateProgress {
        event: BackendUpdateProgressEvent,
    },
    GroupTaskChanged {
        event: GroupTaskChangedEvent,
    },
    AppUpdateProgress {
        event: AppUpdateProgressEvent,
    },
    SttModelProgress {
        status: SttModelStatus,
    },
    ActiveRunsChanged {
        runs: Vec<ActiveRunEntry>,
        snapshot_at_ms: SafeU64,
    },
    HiringEvent {
        event: HiringStreamEvent,
    },
    WorkspaceDiagnostics {
        snapshot: WorkspaceDiagnosticsSnapshot,
    },
}

/// Top-level client-to-server wire frame (`Ping` + `Query` / `Command` / `Stream`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    Ping {
        seq: u32,
    },
    Query {
        request_id: RequestId,
        query: QueryRequest,
    },
    Command {
        request_id: RequestId,
        command: CommandRequest,
    },
    Subscribe {
        subscription_id: SubscriptionId,
        topic: StreamTopic,
        since_seq: Option<SafeU64>,
    },
    Unsubscribe {
        subscription_id: SubscriptionId,
    },
}

/// Top-level server-to-client wire frame (`Pong` + `QueryResult` / `CommandAck` / `StreamEvent` / `ResyncRequired` / `Error`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    Pong {
        seq: u32,
        protocol_version: u32,
        host: ExecutionHostId,
        daemon_instance_epoch: SafeU64,
    },
    QueryResult {
        request_id: RequestId,
        result: QueryResponse,
    },
    CommandAck {
        request_id: RequestId,
        result: CommandResponse,
    },
    StreamEvent {
        subscription_id: SubscriptionId,
        daemon_instance_epoch: SafeU64,
        seq: SafeU64,
        payload: StreamPayload,
    },
    ResyncRequired {
        subscription_id: SubscriptionId,
        reason: String,
        current_head_seq: SafeU64,
    },
    Error {
        request_id: Option<RequestId>,
        subscription_id: Option<SubscriptionId>,
        error: ProtocolError,
    },
}
