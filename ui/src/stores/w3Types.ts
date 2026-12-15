// Shared Wave 3 state, preference, and host slice types (strictly typed against `@hexagon/protocol-ts`).
import type {
  AutonomyTier,
  BackendId,
  BackendUpdateInfo,
  BackendUpdatePlan,
  Bot,
  BotAgentOptionsSnapshot,
  BotId,
  CapabilityOverride,
  ConnectorId,
  ConnectorKind,
  ConnectorView,
  CredentialEnrollmentChallenge,
  KeepAwakeMode,
  KeepAwakeState,
  LookAroundConfig,
  LookAroundSuggestion,
  LookAroundSuggestionId,
  MidTurnSwitchPolicy,
  ModelDescriptor,
  NeedsYouDecision,
  NeedsYouEntry,
  NeedsYouEntryId,
  PreparedServiceDraft,
  ProjectEntry,
  ProjectId,
  ProposedPlanId,
  ProviderPresetView,
  QuotaWindow,
  ReplyReference,
  ResolvedModelSelection,
  SafeU64,
  ServiceDraftId,
  ServiceDraftInput,
  ServiceId,
  ServiceProbeResult,
  ServiceTestMode,
  ServiceView,
  SessionId,
  TurnDiffSnapshot,
  TurnId,
  WorkspaceFileEntry,
  WorkspaceScope,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import type { CliInstallStatus, HexClient } from '@/transport'
import type { ToastTone } from '@/components/ui/sonner'
import type { RichComposerAttachment } from '@/lib/attachments'
import type { CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'

export type SessionSortMode = 'recent' | 'category' | 'project' | 'status'
export type EnginesSubTab = 'all' | 'usage' | 'engines'
export type EnginesFilterKey = 'all' | 'ready' | 'action_needed' | 'acp' | 'cli' | 'direct'
export type EnginesViewMode = 'grid' | 'list'
export type SplitLayoutMode = '1x1' | '1x2' | '1x3' | '2x2'
export type WorkbenchTabKind = 'launcher' | 'ide' | 'diff' | 'browser' | 'worktree' | 'terminal'
export type SettingsTab = 'providers' | 'voice' | 'connectors' | 'mcp' | 'skills' | 'general' | 'diagnostics'
export type PermissionMode = 'read_only_plan' | 'controlled_approval' | 'workspace_auto' | 'full_autonomy'
export type GroupReplyTarget = { mode: 'smart' } | { mode: 'all' } | { mode: 'bot'; botId: BotId }

export interface WorkbenchTab {
  id: string
  kind: WorkbenchTabKind
  title?: string
}

export interface VoiceConfig {
  activeModelId: string | null
  languageHint: 'auto' | 'zh-en' | 'zh-CN' | 'en' | 'ja'
  hotwords: string
  aiPolishEnabled: boolean
}

export interface LocalGroupTask {
  id: string
  sessionId: string
  title: string
  status: 'in_progress' | 'waiting' | 'planned' | 'closed'
  assigneeBotId?: BotId
  summary: string
  createdAtMs: number
  comments: { id: string; author: string; text: string; createdAtMs: number }[]
}

export interface W3SliceHost {
  client: HexClient
  bots: Bot[]
  activeSessionId: SessionId | null
  sidecarOpen: boolean
  setSidecarOpen: (open: boolean) => void
  setSettingsOpen: (open: boolean) => void
  pushToast: (toast: { tone: ToastTone; text: string; code?: string }) => number
}

export interface ServicesSlice {
  providerPresets: ProviderPresetView[]
  services: ServiceView[]
  serviceModelsById: Record<string, ModelDescriptor[]>
  connectors: ConnectorView[]
  quotaWindows: QuotaWindow[]
  quotaObservedAtMs: SafeU64 | null
  keepAwakeState: KeepAwakeState | null
  backendUpdates: BackendUpdateInfo[]
  backendUpdatePlans: Record<BackendId, BackendUpdatePlan | null>
  backendUpdateLogs: Record<BackendId, string[]>
  backendUpdatingId: BackendId | null
  cliStatus: CliInstallStatus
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
  refreshQuotaWindows: (backendId?: BackendId | null) => Promise<void>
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
  resolvingNeedsYouId: NeedsYouEntryId | null

  refreshProjects: () => Promise<void>
  addProject: (workspace: WorkspaceScope, opts?: { display_name?: string | null; default_bot_id?: BotId | null; rules_markdown?: string | null; pinned?: boolean }) => Promise<ProjectEntry | null>
  updateProject: (projectId: ProjectId, expectedRev: SafeU64, patch: { display_name?: string | null; default_bot_id?: BotId | null; rules_markdown?: string | null; pinned?: boolean | null; archived?: boolean | null }) => Promise<ProjectEntry | null>
  removeProject: (projectId: ProjectId, expectedRev: SafeU64) => Promise<boolean>
  refreshNeedsYou: (workspaceScopeId?: WorkspaceScopeId | null) => Promise<void>
  resolveNeedsYou: (entry: NeedsYouEntry, decision: NeedsYouDecision, note?: string | null) => Promise<'resolved' | 'cancelled' | 'failed'>
  refreshLookAroundSuggestions: (botId?: BotId | null) => Promise<void>
  updateLookAroundConfig: (botId: BotId, config: LookAroundConfig) => Promise<boolean>
  triggerLookAround: (botId: BotId, workspaceScopeId?: WorkspaceScopeId | null) => Promise<boolean>
  dispatchLookAroundSuggestion: (suggestionId: LookAroundSuggestionId, targetSessionId?: SessionId | null) => Promise<boolean>
  updateBotSettings: (
    bot: Bot,
    patch: {
      display_name?: string
      soul_markdown?: string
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

  setReplyTo: (sessionId: SessionId, ref: ReplyReference | null) => void
  addRichAttachments: (sessionId: SessionId, items: RichComposerAttachment[]) => void
  removeRichAttachment: (sessionId: SessionId, id: string) => void
  clearRichAttachments: (sessionId: SessionId, revoke?: boolean) => void
  loadWorkspaceFiles: (sessionId: SessionId, scopeId: WorkspaceScopeId, relDir?: string | null) => Promise<WorkspaceFileEntry[]>
  openWorkspaceFile: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string, line?: number) => Promise<boolean>
  openVirtualPreviewFile: (virtualPath: string, content: string) => void
  updateIdeDraft: (relPath: string, content: string) => void
  saveWorkspaceFile: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string) => Promise<'saved' | 'conflict' | 'failed'>
  closeIdeTab: (relPath: string) => void
  setIdeActivePath: (relPath: string | null) => void
  loadTurnDiff: (sessionId: SessionId, turnId?: TurnId | null) => Promise<TurnDiffSnapshot | null>
  revertTurnCheckpoint: (sessionId: SessionId, turnId: TurnId) => Promise<boolean>
  compactSessionContext: (sessionId: SessionId) => Promise<boolean>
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
  splitLayout: SplitLayoutMode
  splitPaneSessionIds: string[]
  settingsActiveTab: SettingsTab
  customAvatars: Record<string, CustomAvatarMeta>
  autonomyLevel: AutonomyTier
  permissionModeBySession: Record<string, PermissionMode>
  reasoningEffortBySession: Record<string, string>
  groupReplyTargetBySession: Record<string, GroupReplyTarget>
  voiceConfig: VoiceConfig
  localGroupTasks: LocalGroupTask[]
  recentMentionIds: string[]

  setSessionSortMode: (mode: SessionSortMode) => void
  togglePinSession: (sessionId: string) => void
  setEnginesActiveTab: (tab: EnginesSubTab) => void
  setEnginesFilter: (filter: EnginesFilterKey) => void
  setEnginesViewMode: (mode: EnginesViewMode) => void
  setSplitLayout: (layout: SplitLayoutMode) => void
  setSplitPaneSession: (paneIdx: number, sessionId: string) => void
  setSettingsActiveTab: (tab: SettingsTab) => void
  openSettingsOnTab: (tab: SettingsTab) => void
  setCustomAvatar: (entityId: string, meta: CustomAvatarMeta | null) => void
  setAutonomyLevel: (level: AutonomyTier) => void
  setPermissionMode: (sessionId: string, mode: PermissionMode) => void
  setReasoningEffort: (sessionId: string, effort: string) => void
  setGroupReplyTarget: (sessionId: string, target: GroupReplyTarget) => void
  updateVoiceConfig: (patch: Partial<VoiceConfig>) => void
  addLocalGroupTask: (sessionId: string, title: string, summary: string, assigneeBotId?: BotId) => void
  updateLocalGroupTaskStatus: (taskId: string, status: LocalGroupTask['status']) => void
  addLocalGroupTaskComment: (taskId: string, author: string, text: string) => void
  recordMentionUse: (id: string) => void
}

export type W3Slice = ServicesSlice &
  ProjectsNeedsYouSlice &
  WorkbenchSlice &
  UiPrefsSlice & {
    refreshW3Core: () => Promise<void>
  }
