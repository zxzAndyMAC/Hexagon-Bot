// Shared Wave 3 / 3.2A / D41 / D42 state, preference, and host slice types (strictly typed against `@hexagon/protocol-ts`).
import type {
  AgentBackendStatus,
  AppSettings,
  AppSettingsPatch,
  AttachmentToken,
  AutonomyTier,
  AvatarCrop,
  AvatarSpec,
  AvatarTarget,
  BackendId,
  BackendUpdateInfo,
  BackendUpdatePlan,
  Bot,
  BotAgentOptionsSnapshot,
  BotId,
  CanonicalSessionSnapshot,
  CapabilityOverride,
  ConnectorId,
  ConnectorKind,
  ConnectorView,
  CredentialEnrollmentChallenge,
  DiffAnnotationRef,
  DraftConflict,
  FallbackChain,
  Group,
  KeepAwakeMode,
  KeepAwakeState,
  LifecycleHookSpecSummary,
  LookAroundConfig,
  LookAroundSuggestion,
  LookAroundSuggestionId,
  McpServerId,
  McpServerSummary,
  McpServerTransportSpec,
  MessageAttachment,
  MidTurnSwitchPolicy,
  ModelDescriptor,
  ModelRoute,
  NeedsYouDecision,
  NeedsYouEntry,
  NeedsYouEntryId,
  PreparedServiceDraft,
  ProjectEntry,
  ProjectId,
  ProposedPlanId,
  ProtocolError,
  ProviderPresetView,
  QuotaWindow,
  RecoveryQueueSnapshot,
  ReplyReference,
  ResolvedModelSelection,
  SafeU64,
  SecretRefDescriptor,
  ServiceDraftId,
  ServiceDraftInput,
  ServiceId,
  ServiceProbeResult,
  ServiceTestMode,
  ServiceView,
  SessionId,
  SessionPermissionMode,
  SessionSummary,
  SessionTarget,
  Sha256Hex,
  SkillManifestSummary,
  SkillScope,
  SlashCommandSummary,
  SpeechCredentialProvider,
  SteerDisposition,
  StreamDeltaEvent,
  ToolApprovalId,
  ToolApprovalResolution,
  ToolPermissionProfile,
  TurnDiffSnapshot,
  TurnId,
  UpgradeStatusSnapshot,
  UsageAttributionDimension,
  UsageReport,
  WorkspaceFileEntry,
  WorkspaceScope,
  WorkspaceScopeId,
  WorktreeId,
  WorktreeReclaimOutcome,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import type {
  CliInstallStatus,
  CliStatusResult,
  DesktopAttachmentBatch,
  DesktopPickedAttachment,
  HexClient,
  ShellPathStatus,
  SystemPermissionKind,
  SystemPermissionRow,
} from '@/transport'
import type { ToastTone } from '@/components/ui/sonner'
import type { RichComposerAttachment } from '@/lib/attachments'
import type { PastedSnippet } from '@/lib/markdownComposer'
import type { BoundWorkspaceScope } from '@/lib/workspaceScope'
import type { CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'
import type { EntryFullTextHydrationError } from './sessionSnapshotLoader'

export type SessionSortMode = 'recent' | 'category' | 'project' | 'status'
export type EnginesSubTab = 'usage' | 'engines'
export type EnginesFilterKey = 'all' | 'ready' | 'action_needed' | 'acp' | 'cli' | 'direct'
export type EnginesViewMode = 'grid' | 'list'
export type ProjectsActiveTab = 'saved' | 'bound' | 'sets'
export type ProjectsViewMode = 'list' | 'grid'
export type ProjectsSortMode = 'recent' | 'name' | 'sessions'
export type WorkbenchTabKind = 'launcher' | 'ide' | 'diff' | 'browser' | 'worktree' | 'terminal' | 'artifact'
export type SettingsTab =
  | 'providers'
  | 'voice'
  | 'connectors'
  | 'mcp'
  | 'skills'
  | 'permissions'
  | 'storage'
  | 'general'
  | 'diagnostics'
export type PermissionMode = SessionPermissionMode
export type GroupReplyTarget = { mode: 'smart' } | { mode: 'all' } | { mode: 'bot'; botId: BotId }

export interface RejectedAttachmentNotice {
  id: string
  code: string
  message: string
}

export interface WorkbenchTab {
  id: string
  kind: WorkbenchTabKind
  title?: string
}

export interface NotificationPrefs {
  muteTurn: boolean
  muteNeedsYou: boolean
  mutedSessions: Record<string, boolean>
}

export type QueuePausedReason = 'previous_turn_failed' | 'restored_after_restart' | 'user_stopped'

export interface QueuedComposerMessage {
  id: string
  sessionId: SessionId
  text: string
  mentions: BotId[]
  createdAtMs: number
}

export interface SteerOutcomeRecord {
  turnId: TurnId
  disposition: SteerDisposition
  preview: string
  reason: string | null
  updatedAtMs: number
  steerSeq?: SafeU64 | null
  pendingConfirmation?: boolean
}

export interface PendingDiffAnnotation {
  id: string
  ref: DiffAnnotationRef
}

export type DraftConflictChoice = 'keep_local' | 'use_latest' | 'concat_both'

export interface DraftSaveWarning {
  code: 'text_too_large' | 'stashed_too_large' | 'combined_too_large' | 'too_many_attachments' | 'invalid_control_chars'
  messageKey: string
  maxBytes?: number
  maxAttachments?: number
}

export interface ComposerSendSnapshot {
  rawDraft: string
  snippets: PastedSnippet[]
  attachments: MessageAttachment[]
  richAttachments: RichComposerAttachment[]
  composedText: string
}

export interface W3SliceHost {
  client: HexClient
  backends: AgentBackendStatus[]
  bots: Bot[]
  groups: Group[]
  fallbackChains: FallbackChain[]
  sessions: SessionSummary[]
  snapshots: Record<SessionId, CanonicalSessionSnapshot>
  liveTurns: Record<SessionId, unknown>
  boundWorkspaces: BoundWorkspaceScope[]
  boundWorkspacesLoaded: boolean
  skillManifests?: SkillManifestSummary[]
  worktreeReclaimNotice: {
    workspaceScopeId: WorkspaceScopeId
    worktreeId: WorktreeId
    outcome: WorktreeReclaimOutcome
  } | null
  composerFocusSeq: number
  draftsBySession: Record<SessionId, string>
  pastedSnippetsBySession: Record<SessionId, PastedSnippet[]>
  attachmentsBySession: Record<SessionId, MessageAttachment[]>
  richAttachmentsBySession?: Record<SessionId, RichComposerAttachment[]>
  activeSessionId: SessionId | null
  activeView: 'chat' | 'bots' | 'hiring' | 'usage' | 'needs-you' | 'projects'
  sidecarOpen: boolean
  upgradeStatus: UpgradeStatusSnapshot | null
  recoveryQueue: RecoveryQueueSnapshot | null
  daemonInstanceEpoch: SafeU64 | null
  setActiveView: (view: 'chat' | 'bots' | 'usage' | 'needs-you' | 'projects') => void
  setSidecarOpen: (open: boolean) => void
  setSidecarTab: (tab: 'browser' | 'git' | 'ide') => void
  setSettingsOpen: (open: boolean) => void
  setSessionDraft: (sessionId: SessionId, text: string) => void
  selectSession: (sessionId: SessionId) => Promise<void>
  detachSessionSubscription?: (sessionId: SessionId) => Promise<boolean>
  clearPastedSnippets?: (sessionId: SessionId) => void
  sendMessage: (
    sessionId: SessionId,
    text?: string,
    mentions?: BotId[],
    opts?: { isolateComposer?: boolean; snapshot?: ComposerSendSnapshot },
  ) => Promise<boolean>
  cancelActiveTurn: (sessionId: SessionId) => Promise<boolean>
  refreshWorktrees: (workspaceScopeId: WorkspaceScopeId) => Promise<WorktreeSummary[]>
  refreshMcpServers: (workspaceScopeId?: WorkspaceScopeId | null) => Promise<void>
  refreshSkills: (
    workspaceScopeId?: WorkspaceScopeId | null,
    botId?: BotId | null,
    opts?: { preserveManifests?: boolean },
  ) => Promise<void>
  refreshMemories: () => Promise<void>
  pushToast: (toast: { tone: ToastTone; text: string; code?: string }) => number
}

export interface ServicesSlice {
  providerPresets: ProviderPresetView[]
  services: ServiceView[]
  serviceModelsById: Record<string, ModelDescriptor[]>
  connectors: ConnectorView[]
  quotaWindows: QuotaWindow[]
  quotaObservedAtMs: SafeU64 | null
  quotaRefreshing: boolean
  lastBackendModelUsageReport: UsageReport | null
  keepAwakeState: KeepAwakeState | null
  backendUpdates: BackendUpdateInfo[]
  backendUpdatePlans: Record<BackendId, BackendUpdatePlan | null>
  backendUpdateLogs: Record<BackendId, string[]>
  backendUpdatingId: BackendId | null
  cliStatus: CliInstallStatus
  cliStatusDetail: CliStatusResult | null
  notificationsEnabled: boolean
  agentOptionsByBot: Record<BotId, BotAgentOptionsSnapshot | null>
  activeModelSelectionBySession: Record<SessionId, ResolvedModelSelection | null>
  serviceEnrollmentPending: boolean
  connectorAuthPendingId: string | null

  refreshServices: () => Promise<void>
  prepareService: (draft: ServiceDraftInput, targetServiceId?: ServiceId | null, expectedRev?: SafeU64 | null) => Promise<PreparedServiceDraft | null>
  beginCredentialEnrollment: (draftId: ServiceDraftId) => Promise<CredentialEnrollmentChallenge | null>
  createService: (draftId: ServiceDraftId, credentialReceiptId?: string | null, enabled?: boolean) => Promise<ServiceView | null>
  updateService: (serviceId: ServiceId, expectedRev: SafeU64, draftId: ServiceDraftId, credentialReceiptId?: string | null) => Promise<ServiceView | null>
  setServiceEnabled: (serviceId: ServiceId, expectedRev: SafeU64, enabled: boolean) => Promise<boolean>
  deleteService: (serviceId: ServiceId, expectedRev: SafeU64) => Promise<boolean>
  testService: (serviceOrDraftId: string, mode?: ServiceTestMode, modelId?: string | null) => Promise<ServiceProbeResult | null>
  fetchServiceModels: (serviceOrDraftId: string) => Promise<ModelDescriptor[]>
  refreshConnectors: () => Promise<void>
  connectConnector: (kind: ConnectorKind, scopes: string[], connectorId?: ConnectorId | null) => Promise<ConnectorView | null>
  disconnectConnector: (connectorId: ConnectorId, expectedRev: SafeU64) => Promise<boolean>
  refreshQuotaWindows: (backendId?: BackendId | null, opts?: { forceRefresh?: boolean }) => Promise<void>
  cacheBackendModelUsageReport: (report: UsageReport | null, dimension?: UsageAttributionDimension) => void
  refreshKeepAwake: () => Promise<void>
  setKeepAwakeMode: (mode: KeepAwakeMode, ttlMs?: SafeU64 | null, reason?: string | null) => Promise<boolean>
  refreshBackendUpdates: (backendId?: BackendId | null) => Promise<void>
  prepareBackendUpdate: (backendId: BackendId) => Promise<BackendUpdatePlan | null>
  confirmBackendUpdate: (plan: BackendUpdatePlan) => Promise<boolean>
  refreshCliStatus: () => Promise<CliInstallStatus>
  installCli: () => Promise<CliInstallStatus>
  enableNotifications: () => Promise<boolean>
  loadAgentOptions: (botId: BotId, sessionId?: SessionId | null) => Promise<BotAgentOptionsSnapshot | null>
  selectTurnModel: (sessionId: SessionId, botId: BotId, backendId: BackendId, modelId: string, effort: string | null, policy: MidTurnSwitchPolicy) => Promise<ResolvedModelSelection | null>
}

export interface ProjectsNeedsYouSlice {
  projects: ProjectEntry[]
  needsYouEntries: NeedsYouEntry[]
  lookAroundSuggestions: LookAroundSuggestion[]
  lookAroundErrorByBot: Record<BotId, string | null>
  resolvingNeedsYouId: NeedsYouEntryId | null
  resolvingToolApprovalId: ToolApprovalId | null

  refreshProjects: () => Promise<void>
  addProject: (workspace: WorkspaceScope, opts?: { display_name?: string | null; default_bot_id?: BotId | null; rules_markdown?: string | null; pinned?: boolean }) => Promise<ProjectEntry | null>
  updateProject: (projectId: ProjectId, expectedRev: SafeU64, patch: { display_name?: string | null; default_bot_id?: BotId | null; rules_markdown?: string | null; pinned?: boolean | null; archived?: boolean | null }) => Promise<ProjectEntry | null>
  removeProject: (projectId: ProjectId, expectedRev: SafeU64) => Promise<boolean>
  onWorkspaceUnbound: (workspaceScopeId: WorkspaceScopeId) => void
  refreshNeedsYou: (workspaceScopeId?: WorkspaceScopeId | null) => Promise<void>
  resolveNeedsYou: (entry: NeedsYouEntry, decision: NeedsYouDecision, note?: string | null) => Promise<'resolved' | 'cancelled' | 'failed'>
  resolveToolApproval: (args: {
    sessionId: SessionId
    approvalId: ToolApprovalId
    resolution: ToolApprovalResolution
    requiresHostReceipt: boolean
    entryRequiresHostReceipt?: boolean
    note?: string | null
  }) => Promise<'resolved' | 'cancelled' | 'failed'>
  refreshLookAroundSuggestions: (botId?: BotId | null) => Promise<void>
  updateLookAroundConfig: (botId: BotId, config: LookAroundConfig) => Promise<boolean>
  triggerLookAround: (botId: BotId, workspaceScopeId?: WorkspaceScopeId | null) => Promise<boolean>
  dispatchLookAroundSuggestion: (suggestionId: LookAroundSuggestionId, targetSessionId?: SessionId | null) => Promise<boolean>
  updateBotSettings: (
    bot: Bot,
    patch: {
      display_name?: string
      soul_markdown?: string
      tool_permissions?: ToolPermissionProfile
      default_workspace_id_changed?: boolean
      default_workspace_id?: WorkspaceScopeId | null
      capability_overrides?: CapabilityOverride[] | null
      look_around?: LookAroundConfig | null
    },
  ) => Promise<Bot | null>
}

export interface WorkbenchSlice {
  turnDiffBySession: Record<SessionId, TurnDiffSnapshot | null>
  replyToBySession: Record<SessionId, ReplyReference | null>
  richAttachmentsBySession: Record<SessionId, RichComposerAttachment[]>
  workspaceFilesByKey: Record<string, WorkspaceFileEntry[]>
  workspaceFilesErrorByKey: Record<string, ProtocolError | null>
  workspaceTreeVersionByScope: Record<WorkspaceScopeId, number>
  unknownSideEffectInspectReq: { seq: number; sessionId: SessionId; turnId?: string } | null
  ideOpenTabs: string[]
  ideActivePath: string | null
  ideContentByPath: Record<string, string>
  ideDraftsByPath: Record<string, string>
  ideShaByPath: Record<string, string>
  ideConflictByPath: Record<string, string | null>
  ideTruncatedByPath: Record<string, boolean>
  ideLoadingPath: string | null
  ideSavingPath: string | null
  ideJumpTarget: { path: string; line: number; nonce: number } | null
  workbenchTabs: WorkbenchTab[]
  activeWorkbenchTabId: string | null
  revertingHunkBySession: Record<SessionId, string | null>
  pendingDiffAnnotationsBySession: Record<SessionId, PendingDiffAnnotation[]>

  setReplyTo: (sessionId: SessionId, ref: ReplyReference | null) => void
  addRichAttachments: (sessionId: SessionId, items: RichComposerAttachment[]) => void
  removeRichAttachment: (sessionId: SessionId, id: string) => void
  clearRichAttachments: (sessionId: SessionId, revoke?: boolean) => void
  loadWorkspaceFiles: (
    sessionId: SessionId,
    scopeId: WorkspaceScopeId,
    relDir?: string | null,
    opts?: { silent?: boolean },
  ) => Promise<WorkspaceFileEntry[]>
  bumpWorkspaceTreeVersion: (scopeId: WorkspaceScopeId) => void
  requestInspectUnknownSideEffect: (sessionId: SessionId, turnId?: string) => void
  openWorkspaceFile: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string, line?: number) => Promise<boolean>
  openVirtualPreviewFile: (virtualPath: string, content: string) => void
  updateIdeDraft: (relPath: string, content: string) => void
  saveWorkspaceFile: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string) => Promise<'saved' | 'conflict' | 'failed'>
  revealWorkspaceFile: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string) => Promise<boolean>
  openWorkspaceFileWith: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string) => Promise<boolean>
  closeIdeTab: (relPath: string) => void
  setIdeActivePath: (relPath: string | null) => void
  loadTurnDiff: (sessionId: SessionId, turnId?: TurnId | null) => Promise<TurnDiffSnapshot | null>
  revertTurnCheckpoint: (sessionId: SessionId, turnId: TurnId) => Promise<boolean>
  revertTurnHunk: (
    sessionId: SessionId,
    turnId: TurnId,
    relPath: string,
    hunkIndex: number,
    expectedSha256: Sha256Hex,
  ) => Promise<'reverted' | 'conflict' | 'failed'>
  addDiffAnnotation: (
    sessionId: SessionId,
    ref: DiffAnnotationRef,
  ) => { ok: true; item: PendingDiffAnnotation } | { ok: false; errorKey: string }
  removeDiffAnnotation: (sessionId: SessionId, id: string) => void
  clearDiffAnnotations: (sessionId: SessionId) => void
  resetWorkbenchTransient: () => void
  compactSessionContext: (sessionId: SessionId, focusHint?: string | null) => Promise<boolean>
  setContextPolicy: (sessionId: SessionId, autoCompactThresholdPct?: number | null, workingBudgetTokens?: SafeU64 | null) => Promise<boolean>
  handoffSession: (sessionId: SessionId, focusHint?: string | null) => Promise<SessionSummary | null>
  reviewProposedPlan: (sessionId: SessionId, planId: ProposedPlanId, approved: boolean, revisionNote?: string | null) => Promise<boolean>
  openWorkbenchTab: (kind: WorkbenchTabKind, title?: string) => void
  activateWorkbenchTab: (id: string) => void
  closeWorkbenchTab: (id: string) => void
  addLauncherWorkbenchTab: () => void
}

export interface UiPrefsSlice {
  sessionSortMode: SessionSortMode
  pinnedSessionIds: string[]
  enginesActiveTab: EnginesSubTab
  enginesFilter: EnginesFilterKey
  enginesViewMode: EnginesViewMode
  settingsActiveTab: SettingsTab
  customAvatars: Record<string, CustomAvatarMeta>
  autonomyLevel: AutonomyTier
  permissionModeBySession: Record<string, PermissionMode>
  reasoningEffortBySession: Record<string, string>
  groupReplyTargetBySession: Record<string, GroupReplyTarget>
  recentMentionIds: string[]
  nativePromptPendingCount: number
  sidebarProjectFilterScopeId: WorkspaceScopeId | null
  editingProjectId: ProjectId | null
  projectsActiveTab: ProjectsActiveTab
  projectsTabUserSelected: boolean
  projectsViewMode: ProjectsViewMode
  projectsSortMode: ProjectsSortMode

  setSessionSortMode: (mode: SessionSortMode) => void
  togglePinSession: (sessionId: string) => void
  setEnginesActiveTab: (tab: EnginesSubTab) => void
  setEnginesFilter: (filter: EnginesFilterKey) => void
  setEnginesViewMode: (mode: EnginesViewMode) => void
  setSettingsActiveTab: (tab: SettingsTab) => void
  openSettingsOnTab: (tab: SettingsTab) => void
  setCustomAvatar: (entityId: string, meta: CustomAvatarMeta | null) => void
  setAutonomyLevel: (level: AutonomyTier) => void
  setPermissionMode: (sessionId: string, mode: PermissionMode) => void
  setReasoningEffort: (sessionId: string, effort: string) => void
  setGroupReplyTarget: (sessionId: string, target: GroupReplyTarget) => void
  recordMentionUse: (id: string) => void
  beginNativePrompt: () => void
  endNativePrompt: () => void
  setSidebarProjectFilterScopeId: (scopeId: WorkspaceScopeId | null) => void
  setEditingProjectId: (projectId: ProjectId | null) => void
  setProjectsActiveTab: (tab: ProjectsActiveTab) => void
  setProjectsViewMode: (mode: ProjectsViewMode) => void
  setProjectsSortMode: (mode: ProjectsSortMode) => void
}

export interface AppSettingsSlice {
  appSettings: AppSettings
  appSettingsLoaded: boolean
  appSettingsSaving: boolean
  systemPermissions: SystemPermissionRow[]
  systemPermissionsLoading: boolean
  shellPathStatus: ShellPathStatus | null
  notificationPrefs: NotificationPrefs
  skillCreateError: string | null

  clearSkillCreateError: () => void
  refreshAppSettings: () => Promise<void>
  updateAppSettings: (patch: AppSettingsPatch) => Promise<AppSettings | null>
  setImageGenerationRoute: (route: ModelRoute | null) => Promise<boolean>
  refreshSystemPermissions: () => Promise<SystemPermissionRow[]>
  requestSystemPermission: (kind: SystemPermissionKind) => Promise<SystemPermissionRow | null>
  openSystemPermissionSettings: (kind: SystemPermissionKind) => Promise<void>
  refreshShellPathStatus: () => Promise<ShellPathStatus | null>
  updateNotificationPrefs: (patch: Partial<NotificationPrefs>) => Promise<void>
  toggleSessionNotificationMute: (sessionId: SessionId) => Promise<void>
  syncNotificationContext: (sessionId: SessionId | null) => Promise<void>
  addMcpServer: (input: {
    name: string
    transport: McpServerTransportSpec
    workspace_scope_id?: WorkspaceScopeId | null
    shared_across_sessions?: boolean
    idle_timeout_ms?: SafeU64 | null
    max_rss_bytes?: SafeU64 | null
    secret_refs?: SecretRefDescriptor[]
  }) => Promise<McpServerSummary | null>
  removeMcpServer: (serverId: McpServerId) => Promise<boolean>
  createSkill: (input: {
    name: string
    trigger_description: string
    scope: SkillScope
    body_markdown: string
    slash_command?: SlashCommandSummary | null
    lifecycle_hook?: LifecycleHookSpecSummary | null
  }) => Promise<SkillManifestSummary | null>
  deleteSkill: (name: string, scope: SkillScope) => Promise<'deleted' | 'conflict' | 'not_found' | 'failed'>
  dedupeMemories: (opts?: {
    workspace_scope_id?: WorkspaceScopeId | null
    bot_id?: BotId | null
    dry_run?: boolean
  }) => Promise<{ removed: number; merged: number } | null>
}

export interface MediaAssetsSlice {
  avatarBlobUrlsByHash: Record<Sha256Hex, string>
  previewBlobUrlsByHash: Record<Sha256Hex, string>
  activeMediaBatchId: string | null
  avatarBusy: boolean
  rejectedAttachmentsBySession: Record<string, RejectedAttachmentNotice[]>

  setActiveMediaBatchId: (batchId: string | null) => void
  cancelActiveMediaBatch: () => Promise<void>
  dismissRejectedAttachment: (sessionId: SessionId, id: string) => void
  loadAvatarUrl: (avatarHash: Sha256Hex) => Promise<string | null>
  loadAttachmentPreviewUrl: (previewHash: Sha256Hex) => Promise<string | null>
  revokeCachedAvatarUrl: (avatarHash: Sha256Hex) => void
  revokeAllMediaUrls: () => void
  pickAvatarImage: () => Promise<DesktopPickedAttachment | null>
  uploadAvatar: (target: AvatarTarget, attachmentToken: AttachmentToken, crop?: AvatarCrop | null) => Promise<AvatarSpec | null>
  deleteAvatar: (target: AvatarTarget) => Promise<boolean>
  generateAvatar: (target: AvatarTarget, prompt?: string | null) => Promise<AvatarSpec | null>
  stageDesktopAttachmentBatch: (batch: DesktopAttachmentBatch) => void
  pickNativeComposerAttachments: (sessionId: SessionId) => Promise<boolean>
  pasteNativeComposerImage: (sessionId: SessionId) => Promise<boolean>
}

export interface ComposerQueueSlice {
  queuedMessagesBySession: Record<SessionId, QueuedComposerMessage[]>
  promptHistoryBySession: Record<SessionId, string[]>
  promptHistoryCursorBySession: Record<SessionId, number>
  stashedDraftBySession: Record<SessionId, string | null>
  stashedAttachmentsBySession: Record<SessionId, MessageAttachment[] | null>
  stashedRichAttachmentsBySession: Record<SessionId, RichComposerAttachment[] | null>
  stashedPastedSnippetsBySession: Record<SessionId, PastedSnippet[] | null>
  draftSaveWarningBySession: Record<SessionId, DraftSaveWarning | null>
  draftRevisionBySession: Record<SessionId, SafeU64>
  draftConflictBySession: Record<SessionId, DraftConflict | null>
  selfWindowId: string
  lastSteerOutcomeBySession: Record<SessionId, SteerOutcomeRecord | null>
  steeringInFlightBySession: Record<SessionId, boolean>

  isQueueDispatchInFlight: (sessionId: SessionId) => boolean
  markTurnCompletedWhileSteering: (sessionId: SessionId, turnId: TurnId) => void
  consumeCompletedWhileSteering: (sessionId: SessionId, turnId: TurnId) => boolean
  clearCompletedWhileSteering: (sessionId: SessionId) => void
  clearQueueDispatchGuards: () => void
  resetComposerQueueTransient: () => void
  hydrateSessionDraft: (sessionId: SessionId) => Promise<void>
  onSessionDraftMutated: (sessionId: SessionId, source?: 'text' | 'stash' | 'attachments' | 'blur') => void
  flushPendingDraftSave: (sessionId: SessionId) => Promise<void>
  prepareSessionDraftForSend: (sessionId: SessionId) => Promise<void>
  beginPendingUserSend: (sessionId: SessionId) => void
  endPendingUserSend: (sessionId: SessionId) => void
  onSessionDraftSendOptimisticClear: (sessionId: SessionId) => void
  onSessionDraftSendAccepted: (sessionId: SessionId, opts?: { forceClearServerDraft?: boolean }) => void
  onSessionDraftSendFailed: (sessionId: SessionId, restoredDraft: string) => void
  clearSessionDraftPersistence: (sessionId: SessionId) => void
  migrateSessionDraftPersistence: (fromSessionId: SessionId, toSessionId: SessionId, carriedDraft: string) => void
  applySessionDraftUpdated: (delta: Extract<StreamDeltaEvent, { kind: 'session_draft_updated' }>) => void
  resolveDraftConflict: (sessionId: SessionId, choice: DraftConflictChoice) => Promise<void>
  resetDraftPersistenceTransient: () => void
  enqueueComposerMessage: (sessionId: SessionId, text: string, mentions?: BotId[]) => QueuedComposerMessage | null
  submitComposerMessage: (
    sessionId: SessionId,
    opts?: { explicitText?: string; mentions?: BotId[] },
  ) => Promise<'sent' | 'queued' | 'noop'>
  removeQueuedMessage: (sessionId: SessionId, id: string) => void
  editQueuedMessage: (sessionId: SessionId, id: string) => string | null
  relayNextQueuedMessage: (sessionId: SessionId) => Promise<boolean>
  steerActiveTurn: (
    sessionId: SessionId,
    turnId: TurnId,
    text: string,
    opts?: { queueItemId?: string; attachmentTokens?: AttachmentToken[] },
  ) => Promise<SteerDisposition | null>
  interruptAndRequeueQueued: (sessionId: SessionId, id: string) => Promise<boolean>
  recordTurnSteeredEvent: (delta: Extract<StreamDeltaEvent, { kind: 'turn_steered' }>) => void
  dismissSteerOutcome: (sessionId: SessionId) => void
  recordSentPrompt: (sessionId: SessionId, text: string) => void
  navigatePromptHistory: (sessionId: SessionId, direction: 'up' | 'down') => string | null
  resetPromptHistoryCursor: (sessionId: SessionId) => void
  toggleStashDraft: (sessionId: SessionId) => 'stashed' | 'restored' | 'noop'
}

export interface SessionControlSlice {
  includeArchivedSessions: boolean
  loadingSessionId: SessionId | null
  hydrationErrorsBySession: Record<SessionId, Record<number, EntryFullTextHydrationError>>
  setLoadingSessionId: (sessionId: SessionId | null) => void
  setSessionHydrationErrors: (
    sessionId: SessionId,
    errors: Record<number, EntryFullTextHydrationError>,
  ) => void
  retryEntryFullTextHydration: (sessionId: SessionId, seq: number) => Promise<boolean>
  clearInFlightSessionRefreshes: () => void
  bindDesktopClientEvents: (client: HexClient) => void
  unbindDesktopClientEvents: (client: HexClient) => void
  setIncludeArchivedSessions: (include: boolean) => Promise<void>
  refreshSessionSnapshot: (sessionId: SessionId) => Promise<CanonicalSessionSnapshot | null>
  createNewSession: (
    target?: SessionTarget,
    workspace?: WorkspaceScope,
    title?: string,
    opts?: { isInstant?: boolean },
  ) => Promise<SessionSummary | null>
  updateSessionMeta: (
    sessionId: SessionId,
    patch: { title?: string | null; pinned?: boolean | null; archived?: boolean | null },
  ) => Promise<SessionSummary | null>
  setSessionPermissionMode: (sessionId: SessionId, mode: SessionPermissionMode) => Promise<boolean>
  switchEmptySessionTarget: (sessionId: SessionId, target: SessionTarget, title?: string) => Promise<SessionSummary | null>
  bindWorkspace: (sessionId: SessionId, workspace: WorkspaceScope) => Promise<void>
  detachWorkspace: (sessionId: SessionId) => Promise<void>
}

import type { SplitPaneSlice } from './splitPaneSlice'
import type { GroupTasksSlice } from './groupTasksSlice'
import type { HistorySearchSlice } from './historySearchSlice'
import type { SessionDeepOpsSlice } from './sessionDeepOpsSlice'
import type { WorkspacePolicySlice } from './workspacePolicySlice'
import type { UpgradeOpsSlice } from './upgradeOpsSlice'
import type { SettingsOpsSlice } from './settingsOpsSlice'
import type { SlashCommandsSlice } from './slashCommandsSlice'
import type { VoiceSlice } from './voiceSlice'
import type { ActiveRunsSlice } from './activeRunsSlice'
import type { ArtifactsSlice } from './artifactsSlice'
import type { HiringSlice } from './hiringSlice'

export type W3Slice = ServicesSlice &
  ProjectsNeedsYouSlice &
  WorkbenchSlice &
  UiPrefsSlice &
  AppSettingsSlice &
  MediaAssetsSlice &
  ComposerQueueSlice &
  SessionControlSlice &
  SplitPaneSlice &
  GroupTasksSlice &
  HistorySearchSlice &
  SessionDeepOpsSlice &
  WorkspacePolicySlice &
  UpgradeOpsSlice &
  SettingsOpsSlice &
  SlashCommandsSlice &
  VoiceSlice &
  ActiveRunsSlice &
  ArtifactsSlice &
  HiringSlice & {
    speechDeletingProvider: SpeechCredentialProvider | null
    deleteSpeechCredential: (provider: SpeechCredentialProvider) => Promise<boolean>
    refreshW3Core: () => Promise<void>
  }
