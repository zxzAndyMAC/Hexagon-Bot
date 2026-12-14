//! Top-level three-channel (`Query / Command / Stream`) versioned wire frames.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::backend_telemetry::{
    AgentBackendStatus, BackendKind, DebugLogStatus, GuideAction, GuideResult,
    UsageAttributionDimension, UsageExportFormat, UsageExportPayload, UsageMicroCardTick,
    UsageReport, UsageWindow,
};
use crate::bot_group::{
    Bot, ComposeDraftRequest, ComposeDraftStreamEvent, ConfirmDraftRequest, DeleteMemoryResult,
    FallbackChain, FallbackSlot, Group, GroupPolicy, MemoryEntry, MemoryKind, MemoryScope, Soul,
    SoulPolishMode, SoulPolishResult, ToolPermissionProfile,
};
use crate::cua_browser::{
    CuaControlAction, CuaEmergencyStopAck, CuaGlobalSnapshot, CuaRunSnapshot,
};
use crate::primitives::{
    BackendId, BotId, CredentialHandleId, CuaRunId, DraftId, ExecutionHostId, FallbackChainId,
    GroupId, MemoryId, ProcessCleanupStatus, ProtocolError, ProtocolVersionInfo, RequestId,
    SafeU64, SessionId, SubscriptionId, TurnId, WorkspaceScopeId,
};
use crate::session::{
    CanonicalSessionSnapshot, MessageAttachment, MidTurnSwitchPolicy, SessionSummary,
    SessionTarget, StreamDeltaEvent, WorkspaceScope,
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
    CreateSession {
        target: SessionTarget,
        workspace: WorkspaceScope,
        title: Option<String>,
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
        session_id: SessionId,
        text: String,
        attachments: Vec<MessageAttachment>,
        mentions: Vec<BotId>,
        override_backend_id: Option<BackendId>,
        override_model_id: Option<String>,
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
    SessionTimeline { session_id: SessionId },
    ComposeDraft { draft_id: DraftId },
    BackendStatus,
    UsageMicroCard,
    CuaStatus { session_id: Option<SessionId> },
    CuaGlobalStatus,
}

impl StreamTopic {
    /// Returns whether this topic uses snapshot delivery (zero-change zero-push) or
    /// strict append-only incremental log delivery.
    #[must_use]
    pub const fn delivery_mode(&self) -> StreamDeliveryMode {
        match self {
            Self::SessionTimeline { .. } | Self::ComposeDraft { .. } => {
                StreamDeliveryMode::AppendOnlyLog
            }
            Self::BackendStatus
            | Self::UsageMicroCard
            | Self::CuaStatus { .. }
            | Self::CuaGlobalStatus => StreamDeliveryMode::Snapshot,
        }
    }
}

/// Typed event payload pushed by the server on an active stream subscription.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "channel", rename_all = "snake_case")]
pub enum StreamPayload {
    SessionDelta { delta: StreamDeltaEvent },
    ComposeDraft { event: ComposeDraftStreamEvent },
    BackendUpdated { backend: Box<AgentBackendStatus> },
    UsageMicroCard { tick: UsageMicroCardTick },
    CuaUpdated { snapshot: CuaRunSnapshot },
    CuaGlobalStatus { snapshot: CuaGlobalSnapshot },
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
