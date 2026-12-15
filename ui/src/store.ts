// Central Zustand state store for Hexagon v2 (Views 1-4 + AppShell + Transport lifecycle).
// Directly consumes zero-drift types from @hexagon/protocol-ts; only transient UI state is defined locally.
import { create } from 'zustand'
import {
  MAX_BROWSER_FRAME_CHUNK_BYTES,
  MEMORY_UNDO_WINDOW_MS,
  type ActionId as ProtocolActionId,
  type AgentBackendStatus,
  type AssemblyDraft,
  type BackendId,
  type BackendKind,
  type Bot,
  type BotId,
  type BrowserAnnotationDraft,
  type BrowserDiagnosticsSnapshot,
  type BrowserFrameSummary,
  type BrowserInputAction,
  type BrowserNavigationAction,
  type BrowserSessionLifecycleState,
  type BrowserViewport,
  type CanonicalSessionSnapshot,
  type CommandId,
  type ComposeDraftKind,
  type CuaControlAction,
  type CuaEmergencyStopAck,
  type CuaGlobalSnapshot,
  type CuaRunSnapshot,
  type DebugLogStatus,
  type DraftId,
  type ElementAnnotation,
  type FallbackChain,
  type FallbackChainId,
  type FallbackSlot,
  type FrameId,
  type GitHubQueryKind,
  type GitHubSummaryPage,
  type Group,
  type GroupId,
  type GroupPolicy,
  type GuideAction,
  type GuideResult,
  type HookApprovalRequestSummary,
  type HookExecutionOutcome,
  type ImagePoint,
  type McpServerControlAction,
  type McpServerId,
  type McpServerSummary,
  type MemoryEntry,
  type MemoryId,
  type MemoryKind,
  type MemoryScope,
  type MessageAttachment,
  type MidTurnSwitchPolicy,
  type Osc7501Event,
  type ProcessCleanupStatus,
  type ProtocolError,
  type PtyBackpressureNotice,
  type PtyDimensions,
  type PtyInputLane,
  type PtySessionId,
  type PtySessionSummary,
  type RecoveryHumanDecision,
  type RecoveryQueueSnapshot,
  type ReplyTarget,
  type SafeU64,
  type ScmHookActionKind,
  type ScmRequestPriority,
  type SessionId,
  type SessionPermissionMode,
  type SessionSummary,
  type SessionTarget,
  type Sha256Hex,
  type SkillBindingSummary,
  type SkillManifestSummary,
  type SoulPolishMode,
  type SoulPolishResult,
  type StreamDeltaEvent,
  type ToolReceiptSummary,
  type TurnId,
  type UpgradeStatusSnapshot,
  type UsageAttributionDimension,
  type UsageExportFormat,
  type UsageExportPayload,
  type UsageMicroCardTick,
  type UsageReport,
  type UsageWindow,
  type WorkspaceScope,
  type WorkspaceScopeId,
  type WorktreeId,
  type WorktreeReclaimOutcome,
  type WorktreeReclaimStage,
  type WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from './i18n'
import { filterOutboundInlineAttachments, revokeAttachmentObjectUrls } from './lib/attachments'
import { clampBrowserViewport } from './lib/browserViewport'
import { formatBytes } from './lib/formatBytes'
import { formatProtocolErrorMessage } from './lib/formatProtocolError'
import { composeOutgoingMessage, type PastedSnippet } from './lib/markdownComposer'
import {
  collectTrustedWorkspaces,
  dedupeBoundWorkspaces,
  isTrustedDaemonWorkspace,
  readableWorkspaceDisplayName,
  type BoundWorkspaceScope,
} from './lib/workspaceScope'
import { themeSlice, type ThemeSlice } from './storeTheme'
import { createW3Slice, type W3Slice } from './storeW3'
import { readPersistedDrafts, writePersistedDraft } from './stores/composerQueueSlice'
export type {
  EnginesFilterKey,
  EnginesSubTab,
  EnginesViewMode,
  GroupReplyTarget,
  LocalGroupTask,
  NotificationPrefs,
  PermissionMode,
  QueuedComposerMessage,
  SessionSortMode,
  SettingsTab,
  VoiceConfig,
  WorkbenchTab,
  WorkbenchTabKind,
} from './storeW3'
import type { ActionId } from './keymap'
import type { ToastTone } from './components/ui/sonner'
import {
  createHexClient,
  normalizeProtocolError,
  ProtocolErrorException,
  shouldRoutePermissionModeNative,
  type CuaStopTriggerSource,
  type HexClient,
  type PickWorkspaceResult,
  type ResyncNotice,
  type StreamSubscriptionHandle,
} from './transport'
import { SIDEBAR_DEFAULT_WIDTH, SIDECAR_DEFAULT_WIDTH } from './layout'

export type MainView = 'chat' | 'needs-you' | 'projects' | 'bots' | 'usage'

export interface Toast {
  id: number
  tone: ToastTone
  icon?: 'undo'
  text: string
  code?: string
  durationMs?: number
  action?: { label: string; run: () => unknown | Promise<unknown> }
}

export interface ConfirmReq {
  title: string
  body?: string
  danger?: boolean
  confirmLabel?: string
  confirmAction?: ActionId
  cancelAction?: ActionId
  input?: { placeholder?: string; required?: boolean }
  alternate?: { label: string; action?: ActionId; run: () => unknown | Promise<unknown> }
  skipRefresh?: boolean
  run: (inputValue?: string) => unknown | Promise<unknown>
}

export interface LiveTurnState {
  session_id: SessionId
  turn_id: TurnId
  bot_id: BotId
  attempt_epoch: SafeU64
  last_seq: SafeU64
  backend_id: BackendId
  model_id: string
  text: string
  reasoning: string
  reasoning_elapsed_ms: SafeU64
  live_tok_per_sec: number | null
  tool_receipts: ToolReceiptSummary[]
  status: 'streaming' | 'completed' | 'failed' | 'cancelled'
  error: ProtocolError | null
}

export interface SessionInlineError {
  session_id: SessionId
  turn_id?: TurnId
  error: ProtocolError
}

interface SubscriptionRegistry {
  global: StreamSubscriptionHandle[]
  sessionSub: StreamSubscriptionHandle | null
  draftSub: StreamSubscriptionHandle | null
  draftSubDraftId: DraftId | null
  browserSub: StreamSubscriptionHandle | null
  browserSubSessionId: SessionId | null
  ptySub: StreamSubscriptionHandle | null
  ptySubSessionId: PtySessionId | null
}

export type GuideBackendOutcome =
  | { ok: true; result: GuideResult }
  | { ok: false; error: ProtocolError }

export type BindCredentialOutcome =
  | { ok: true }
  | { ok: false; error: ProtocolError }

function isOverrideValidForSession(
  sessionId: SessionId,
  override: { backend_id: BackendId; model_id: string },
  sessions: SessionSummary[],
  snapshots: Record<SessionId, CanonicalSessionSnapshot>,
  bots: Bot[],
  groups: Group[],
  fallbackChains: FallbackChain[],
): boolean {
  const summary = snapshots[sessionId]?.summary ?? sessions.find((s) => s.session_id === sessionId)
  if (!summary) return false
  const chainIds = new Set<FallbackChainId>()
  const target = summary.target
  if (target.kind === 'direct_bot') {
    const bot = bots.find((b) => b.bot_id === target.bot_id)
    if (!bot) return false
    chainIds.add(bot.fallback_chain_id)
  } else {
    const group = groups.find((g) => g.group_id === target.group_id)
    if (!group) return false
    for (const botId of group.member_bot_ids) {
      const bot = bots.find((b) => b.bot_id === botId)
      if (bot) chainIds.add(bot.fallback_chain_id)
    }
  }
  for (const cid of chainIds) {
    const chain = fallbackChains.find((c) => c.chain_id === cid)
    if (!chain) continue
    if (
      chain.slots.some(
        (slot) =>
          slot.health.kind !== 'disabled' &&
          slot.backend_id === override.backend_id &&
          slot.model_id === override.model_id,
      )
    ) {
      return true
    }
  }
  return false
}

/**
 * Prunes any per-session engine override whose (backend_id, model_id) slot is no longer an active
 * enabled slot in the session's governing FallbackChain(s). Pure reorders preserve valid overrides;
 * removing, disabling, mutating, or switching chains clears invalidated overrides permanently.
 */
function pruneInvalidOverrides(
  overrides: Record<SessionId, { backend_id: BackendId; model_id: string } | null>,
  sessions: SessionSummary[],
  snapshots: Record<SessionId, CanonicalSessionSnapshot>,
  bots: Bot[],
  groups: Group[],
  fallbackChains: FallbackChain[],
): Record<SessionId, { backend_id: BackendId; model_id: string } | null> {
  let changed = false
  const next: Record<SessionId, { backend_id: BackendId; model_id: string } | null> = {}
  for (const [sid, ov] of Object.entries(overrides)) {
    if (!ov) continue
    if (isOverrideValidForSession(sid, ov, sessions, snapshots, bots, groups, fallbackChains)) {
      next[sid] = ov
    } else {
      changed = true
    }
  }
  return changed ? next : overrides
}

export interface AppState extends ThemeSlice, W3Slice {
  // Transport & connection readiness (no undefined events; probed via protocol_info)
  client: HexClient
  connected: boolean
  connectionError: ProtocolError | null
  bootstrapping: boolean
  daemonInstanceEpoch: SafeU64 | null
  hostAlert: { error: ProtocolError; requestId: string | null } | null

  // Shell layout
  activeView: MainView
  sidebarWidth: number
  sidebarCollapsed: boolean
  sidecarOpen: boolean
  sidecarWidth: number
  sidecarFullWidth: boolean
  focusMode: boolean
  commandPaletteOpen: boolean
  settingsOpen: boolean
  composerFocusSeq: number

  // View 4 transient UI state + Wave 2A Built-in Browser state
  sidecarTab: 'browser' | 'git'
  browserAnnotateMode: boolean
  browserDevToolsOpen: boolean
  browserUrl: string
  browserSessionId: SessionId | null
  browserAttemptGen: number
  browserClosingPending: boolean
  browserLifecycle: BrowserSessionLifecycleState
  browserFrame: BrowserFrameSummary | null
  browserFrameBlobUrl: string | null
  browserFrameLoading: boolean
  browserFrameError: string | null
  browserLastOpenError: string | null
  browserFrameResetSeq: number
  browserDiagnostics: BrowserDiagnosticsSnapshot | null
  browserLastDraft: BrowserAnnotationDraft | null

  // D16/D18 Git Worktree, GitHub PR & SCM Hooks state
  worktreesByScope: Record<WorkspaceScopeId, WorktreeSummary[]>
  reclaimingWorktreeIds: Record<string, boolean>
  worktreeReclaimNotice: {
    workspaceScopeId: WorkspaceScopeId
    worktreeId: WorktreeId
    outcome: WorktreeReclaimOutcome
  } | null
  githubSummaryByScope: Record<WorkspaceScopeId, GitHubSummaryPage | null>
  githubLoading: boolean
  pendingHookPlan: HookApprovalRequestSummary | null
  lastHookOutcome: HookExecutionOutcome | null
  workspacePopoverRequestSeq: number

  // D18/D19 Centralized MCP Multiplexer & Skills state
  mcpServers: McpServerSummary[]
  mcpControllingId: McpServerId | null
  skillManifests: SkillManifestSummary[]
  skillBindings: SkillBindingSummary[]
  skillUpdatingKey: string | null

  // D18 Managed Terminal PTY + OSC 7501 state (collapsed by default)
  ptyDrawerOpen: boolean
  ptySession: PtySessionSummary | null
  ptyChunks: string[]
  ptyOscEvents: Osc7501Event[]
  ptyBackpressure: PtyBackpressureNotice | null
  ptyExited: { exit_code: number | null; cleanup: ProcessCleanupStatus } | null

  // D21 Upgrade Status & Restart Recovery state
  upgradeStatus: UpgradeStatusSnapshot | null
  recoveryQueue: RecoveryQueueSnapshot | null
  resolvingCheckpointKey: string | null

  // Domain entities (strictly @hexagon/protocol-ts types)
  boundWorkspaces: BoundWorkspaceScope[]
  boundWorkspacesLoaded: boolean
  pickingWorkspace: boolean
  unbindingWorkspaceId: WorkspaceScopeId | null
  sessions: SessionSummary[]
  activeSessionId: SessionId | null
  sessionSearch: string
  snapshots: Record<SessionId, CanonicalSessionSnapshot>
  liveTurns: Record<SessionId, LiveTurnState>
  sessionErrors: Record<SessionId, SessionInlineError | null>
  draftsBySession: Record<SessionId, string>
  pastedSnippetsBySession: Record<SessionId, PastedSnippet[]>
  attachmentsBySession: Record<SessionId, MessageAttachment[]>
  overrideBackendBySession: Record<SessionId, { backend_id: BackendId; model_id: string } | null>

  bots: Bot[]
  groups: Group[]
  fallbackChains: FallbackChain[]
  memories: MemoryEntry[]
  selectedBotId: BotId | null
  selectedGroupId: GroupId | null
  composeDraft: AssemblyDraft | null
  composeDraftId: DraftId | null
  composeLoading: boolean
  composeCancelling: boolean
  composeCancelled: boolean
  composeError: ProtocolError | null
  cancelledDraftIds: Set<DraftId>
  soulPolishPreview: SoulPolishResult | null

  backends: AgentBackendStatus[]
  backendFilter: BackendKind | null
  probingBackends: boolean
  usageWindow: UsageWindow
  usageDimension: UsageAttributionDimension
  usageReport: UsageReport | null
  usageMicroCard: UsageMicroCardTick | null
  lastExport: UsageExportPayload | null

  cuaGlobalSnapshot: CuaGlobalSnapshot | null
  cuaSnapshot: CuaRunSnapshot | null
  cuaError: ProtocolError | null
  cuaAnnouncement: string
  lastCuaStopAck: CuaEmergencyStopAck | null
  lastCuaStopSource: CuaStopTriggerSource | null

  // D20 Debug Logging state
  debugLogStatus: DebugLogStatus | null
  debugLogLoading: boolean
  debugLogToggling: boolean
  debugLogExporting: string | null
  debugLogClearing: string | null
  lastDebugBundleExport: { archive_path: string; bytes: SafeU64; redacted: boolean } | null
  debugBundleEmptyNotice: boolean

  // Feedback queues
  toasts: Toast[]
  confirmReq: ConfirmReq | null

  // Actions
  setClient: (client: HexClient) => Promise<void>
  bootstrap: () => Promise<void>
  disposeTransport: () => Promise<void>
  clearHostAlert: () => void

  setActiveView: (view: MainView) => void
  setSidebarWidth: (w: number) => void
  toggleSidebar: () => void
  setSidebarCollapsed: (collapsed: boolean) => void
  toggleBrowserSidecar: () => void
  setSidecarOpen: (open: boolean) => void
  setSidecarWidth: (w: number) => void
  toggleSidecarFullWidth: () => void
  toggleFocusMode: () => void
  setCommandPaletteOpen: (open: boolean) => void
  setSettingsOpen: (open: boolean) => void
  requestComposerFocus: () => void
  toggleBrowserAnnotateMode: () => void
  setBrowserAnnotateMode: (on: boolean) => void
  toggleBrowserDevTools: () => void
  setBrowserUrl: (url: string) => void
  setSidecarTab: (tab: 'browser' | 'git') => void
  openBrowserSession: (sessionId: SessionId, viewport?: BrowserViewport | null) => Promise<void>
  closeBrowserSession: (sessionId?: SessionId | null, expectedGen?: number | null) => Promise<void>
  navigateBrowser: (sessionId: SessionId, action: BrowserNavigationAction) => Promise<void>
  captureBrowserFrame: (sessionId: SessionId) => Promise<BrowserFrameSummary | null>
  fetchBrowserFrameBlob: (sessionId: SessionId, frame: BrowserFrameSummary) => Promise<string | null>
  refreshBrowserDiagnostics: (sessionId: SessionId) => Promise<void>
  annotateBrowserElement: (
    sessionId: SessionId,
    frameId: FrameId,
    point: ImagePoint,
    userNote: string,
  ) => Promise<BrowserAnnotationDraft | null>
  dispatchBrowserInput: (sessionId: SessionId, action: BrowserInputAction) => Promise<boolean>

  // D16/D18 Git Worktree, GitHub PR & SCM Hooks actions
  refreshWorktrees: (workspaceScopeId: WorkspaceScopeId) => Promise<WorktreeSummary[]>
  createManagedWorktree: (
    workspaceScopeId: WorkspaceScopeId,
    branchName: string,
    baseRef?: string | null,
  ) => Promise<WorktreeSummary | null>
  switchWorktreeBranch: (
    worktreeId: WorktreeId,
    workspaceScopeId: WorkspaceScopeId,
    branchName: string,
  ) => Promise<WorktreeSummary | null>
  reclaimManagedWorktree: (
    worktreeId: WorktreeId,
    workspaceScopeId: WorkspaceScopeId,
    stage?: WorktreeReclaimStage,
  ) => Promise<WorktreeReclaimOutcome | null>
  clearWorktreeReclaimNotice: () => void
  fetchGitHubSummary: (
    workspaceScopeId: WorkspaceScopeId,
    repository: string,
    query?: GitHubQueryKind,
    priority?: ScmRequestPriority,
  ) => Promise<GitHubSummaryPage | null>
  prepareScmHookPlan: (
    worktreeId: WorktreeId,
    action: ScmHookActionKind,
    hooksEnabledByUser?: boolean,
  ) => Promise<HookApprovalRequestSummary | null>
  executeApprovedScmHook: (plan: HookApprovalRequestSummary) => Promise<HookExecutionOutcome | null>
  clearPendingHookPlan: () => void
  requestWorkspacePopoverOpen: () => void

  // D18/D19 Centralized MCP Multiplexer & Skills actions
  refreshMcpServers: (workspaceScopeId?: WorkspaceScopeId | null) => Promise<void>
  controlMcpServer: (serverId: McpServerId, action: McpServerControlAction) => Promise<McpServerSummary | null>
  refreshSkills: (workspaceScopeId?: WorkspaceScopeId | null, botId?: BotId | null) => Promise<void>
  bindBotSkill: (
    botId: BotId,
    skillName: string,
    contentDigest: Sha256Hex,
    workspaceScopeId?: WorkspaceScopeId | null,
  ) => Promise<boolean>
  unbindBotSkill: (
    botId: BotId,
    skillName: string,
    workspaceScopeId?: WorkspaceScopeId | null,
  ) => Promise<boolean>

  // D18 Managed Terminal PTY + OSC 7501 actions
  setPtyDrawerOpen: (open: boolean) => void
  togglePtyDrawer: () => void
  startPtySession: (dimensions?: PtyDimensions, initialLabel?: string | null) => Promise<PtySessionSummary | null>
  writePtyInput: (data: string, lane?: PtyInputLane) => Promise<boolean>
  resizePtySession: (dimensions: PtyDimensions) => Promise<boolean>
  terminatePtySession: (force?: boolean) => Promise<boolean>

  // D21 Upgrade Status & Restart Recovery actions
  refreshUpgradeStatus: () => Promise<UpgradeStatusSnapshot | null>
  refreshRecoveryCheckpoints: (includeTerminal?: boolean) => Promise<RecoveryQueueSnapshot | null>
  resolveRecoveryCheckpoint: (
    commandId: CommandId,
    actionId: ProtocolActionId,
    decision: RecoveryHumanDecision,
  ) => Promise<boolean>

  setSessionSearch: (q: string) => void
  includeArchivedSessions: boolean
  setIncludeArchivedSessions: (include: boolean) => Promise<void>
  selectSession: (sessionId: SessionId) => Promise<void>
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
  setSessionDraft: (sessionId: SessionId, text: string) => void
  addPastedSnippet: (sessionId: SessionId, snippet: PastedSnippet) => void
  removePastedSnippet: (sessionId: SessionId, snippetId: string) => void
  clearPastedSnippets: (sessionId: SessionId) => void
  insertComposerText: (snippet: string) => void
  attachElementAnnotation: (annotation: ElementAnnotation) => void
  addAttachment: (sessionId: SessionId, attachment: MessageAttachment) => void
  removeAttachment: (sessionId: SessionId, index: number) => void
  setSessionBackendOverride: (sessionId: SessionId, override: { backend_id: BackendId; model_id: string } | null) => void
  refreshBoundWorkspaces: () => Promise<void>
  pickAndBindWorkspace: (sessionId?: SessionId | null) => Promise<PickWorkspaceResult | null>
  applyHostBoundWorkspace: (scope: WorkspaceScope) => Promise<void>
  unbindWorkspace: (workspaceScopeId: WorkspaceScopeId) => Promise<boolean>
  bindWorkspace: (sessionId: SessionId, workspace: WorkspaceScope) => Promise<void>
  detachWorkspace: (sessionId: SessionId) => Promise<void>
  sendMessage: (sessionId: SessionId, text?: string, mentions?: BotId[]) => Promise<void>
  cancelActiveTurn: (sessionId: SessionId) => Promise<void>
  switchTurnBackend: (
    sessionId: SessionId,
    botId: BotId,
    backendId: BackendId,
    modelId: string,
    policy: MidTurnSwitchPolicy,
  ) => Promise<void>
  applyStreamDelta: (delta: StreamDeltaEvent) => void

  selectBot: (botId: BotId | null) => void
  selectGroup: (groupId: GroupId | null) => void
  startComposeDraft: (prompt: string, preferredKind?: ComposeDraftKind | null) => Promise<void>
  updateComposeDraft: (draft: AssemblyDraft | null) => void
  confirmComposeDraft: (startSession?: boolean) => Promise<void>
  cancelComposeDraft: () => Promise<boolean>
  saveBotIdentityAndSoul: (botId: BotId, displayName: string, markdown: string) => Promise<boolean>
  updateBotFallbackChain: (botId: BotId, chainId: FallbackChainId) => Promise<boolean>
  polishBotSoul: (botId: BotId, mode: SoulPolishMode) => Promise<void>
  clearSoulPolishPreview: () => void
  createManualBot: (displayName: string) => Promise<Bot | null>
  renameBot: (botId: BotId, displayName: string) => Promise<boolean>
  deleteBot: (botId: BotId) => Promise<Bot | null>
  restoreBot: (bot: Bot) => Promise<Bot | null>
  createManualGroup: (displayName: string) => Promise<Group | null>
  renameGroup: (groupId: GroupId, displayName: string) => Promise<boolean>
  deleteGroup: (groupId: GroupId) => Promise<Group | null>
  restoreGroup: (group: Group) => Promise<Group | null>
  saveGroup: (groupId: GroupId, displayName: string, memberBotIds: BotId[], policy: GroupPolicy) => Promise<void>
  saveFallbackChain: (chainId: FallbackChainId, name: string, shared: boolean, slots: FallbackSlot[]) => Promise<void>
  deleteFallbackChain: (chainId: FallbackChainId) => Promise<boolean>
  refreshMemories: (scope?: MemoryScope | null) => Promise<void>
  upsertMemory: (scope: MemoryScope, kind: MemoryKind, content: string, pinned: boolean, memoryId?: MemoryId | null) => Promise<void>
  toggleMemoryPinned: (memoryId: MemoryId, pinned: boolean) => Promise<void>
  deleteMemory: (memoryId: MemoryId) => Promise<boolean>
  undoDeleteMemory: (memoryId: MemoryId) => Promise<void>

  setBackendFilter: (kind: BackendKind | null) => void
  probeAllBackends: (options?: { notify?: boolean }) => Promise<AgentBackendStatus[] | null>
  guideBackend: (backendId: BackendId, action: GuideAction) => Promise<GuideBackendOutcome>
  bindBackendCredential: (backendId: BackendId, credentialHandleId: string, redactedFingerprint: string) => Promise<BindCredentialOutcome>
  setUsageWindow: (window: UsageWindow) => Promise<void>
  setUsageDimension: (dimension: UsageAttributionDimension) => Promise<void>
  refreshUsageReport: (window?: UsageWindow, dimension?: UsageAttributionDimension) => Promise<void>
  exportUsageReport: (format: UsageExportFormat) => Promise<UsageExportPayload | null>

  emergencyStopCua: () => Promise<{ ok: boolean; frozenMs?: SafeU64; ack?: CuaEmergencyStopAck; error?: ProtocolError }>
  applyCuaEmergencyStopAck: (
    ack: CuaEmergencyStopAck,
    source: CuaStopTriggerSource,
  ) => { ok: boolean; frozenMs?: SafeU64; ack: CuaEmergencyStopAck; error?: ProtocolError }
  controlCuaRun: (action: CuaControlAction) => Promise<void>
  clearCuaError: () => void
  clearLastCuaStopAck: () => void

  refreshDebugLogStatus: () => Promise<void>
  setDebugLogging: (enabled: boolean) => Promise<void>
  exportDebugBundle: (
    workspaceScopeId?: WorkspaceScopeId | null,
  ) => Promise<{ archive_path: string; bytes: SafeU64; redacted: boolean } | null>
  clearDebugLogs: (workspaceScopeId?: WorkspaceScopeId | null) => Promise<SafeU64 | null>
  clearDebugBundleEmptyNotice: () => void

  pushToast: (t: Omit<Toast, 'id'>) => number
  dismissToast: (id: number) => void
  requestConfirm: (req: ConfirmReq) => void
  clearConfirm: (succeeded?: boolean) => void
}

let toastSeq = 1
let sessionLoadToken = 0
let browserOpenGen = 0
let browserOpGen = 0
let browserFrameFetchToken = 0
let activeBrowserFrameFetchKey: string | null = null
let loadedBrowserFrameKey: string | null = null
const MAX_BROWSER_FRAME_TOTAL_BYTES = 16 * 1024 * 1024
const ERROR_TOAST_DURATION_MS = 4000

type BrowserCloseOutcome =
  | 'pending'
  | 'confirmed'
  | 'not_closed_preemptive'
  | 'unknown'
  | 'quarantined'

interface BrowserAttempt {
  gen: number
  sessionId: SessionId
  client: HexClient
  openRpcDispatched: boolean
  openSettled: boolean
  openSucceeded: boolean
  openErrorCode: string | null
  closeRequested: boolean
  closeOutcome: BrowserCloseOutcome
  observedConfirmedCleanup: boolean
  observedQuarantined: boolean
  finalCloseState: BrowserSessionLifecycleState
  openPromise: Promise<void> | null
  closePromise: Promise<void> | null
  teardownPromise: Promise<void> | null
  sub: StreamSubscriptionHandle | null
}

let currentBrowserAttempt: BrowserAttempt | null = null
let pendingBrowserTeardown: Promise<void> | null = null
const unconfirmedBrowserCleanupBySession = new Map<SessionId, BrowserSessionLifecycleState>()

function revokeBrowserBlobUrl(url: string | null | undefined): void {
  if (!url) return
  if (typeof URL !== 'undefined' && typeof URL.revokeObjectURL === 'function') {
    try {
      URL.revokeObjectURL(url)
    } catch {
      // Best-effort Blob URL cleanup.
    }
  }
}

function browserFrameKey(openGen: number, frame: BrowserFrameSummary): string {
  const id = frame.frame_id
  return `${openGen}|${id.session_id}|${id.target_generation}|${id.document_epoch}|${id.sequence}`
}

function isSameFrameId(a: FrameId | null | undefined, b: FrameId | null | undefined): boolean {
  if (!a || !b) return false
  return (
    a.session_id === b.session_id &&
    a.target_generation === b.target_generation &&
    a.document_epoch === b.document_epoch &&
    a.sequence === b.sequence
  )
}

function decodeBase64Strict(raw: string): Uint8Array | null {
  if (typeof raw !== 'string') return null
  if (raw.length === 0) return new Uint8Array(0)
  if (raw.length % 4 !== 0 || !/^[A-Za-z0-9+/]*={0,2}$/.test(raw)) {
    return null
  }
  try {
    if (typeof atob === 'function') {
      const bin = atob(raw)
      const out = new Uint8Array(bin.length)
      for (let i = 0; i < bin.length; i += 1) {
        out[i] = bin.charCodeAt(i)
      }
      return out
    }
    return null
  } catch {
    return null
  }
}
const subRegistry: SubscriptionRegistry = {
  global: [],
  sessionSub: null,
  draftSub: null,
  draftSubDraftId: null,
  browserSub: null,
  browserSubSessionId: null,
  ptySub: null,
  ptySubSessionId: null,
}

async function cleanupSubscriptions(): Promise<void> {
  const handles: StreamSubscriptionHandle[] = [
    ...subRegistry.global,
    ...(subRegistry.sessionSub ? [subRegistry.sessionSub] : []),
    ...(subRegistry.draftSub ? [subRegistry.draftSub] : []),
    ...(subRegistry.browserSub ? [subRegistry.browserSub] : []),
    ...(subRegistry.ptySub ? [subRegistry.ptySub] : []),
  ]
  subRegistry.global = []
  subRegistry.sessionSub = null
  subRegistry.draftSub = null
  subRegistry.draftSubDraftId = null
  subRegistry.browserSub = null
  subRegistry.browserSubSessionId = null
  subRegistry.ptySub = null
  subRegistry.ptySubSessionId = null
  await Promise.allSettled(handles.map((h) => h.unsubscribe()))
}

export const useAppStore = create<AppState>((set, get) => {
  const pushErrorToast = (error: ProtocolError): number =>
    get().pushToast({
      tone: 'err',
      text: formatProtocolErrorMessage(error),
      code: error.code,
      durationMs: ERROR_TOAST_DURATION_MS,
    })

  const invalidateBrowserSurface = (opts?: {
    clearFrame?: boolean
    clearOpenError?: boolean
    bumpOpenGen?: boolean
    bumpResetSeq?: boolean
  }) => {
    browserFrameFetchToken += 1
    activeBrowserFrameFetchKey = null
    loadedBrowserFrameKey = null
    if (opts?.bumpOpenGen) {
      browserOpenGen += 1
      browserOpGen += 1
    }
    const prevUrl = get().browserFrameBlobUrl
    if (prevUrl) {
      revokeBrowserBlobUrl(prevUrl)
    }
    set((s) => ({
      browserFrameBlobUrl: null,
      browserFrameLoading: false,
      browserFrameError: null,
      browserFrame: opts?.clearFrame ? null : s.browserFrame,
      browserLastOpenError: opts?.clearOpenError ? null : s.browserLastOpenError,
      browserFrameResetSeq: opts?.bumpResetSeq ? s.browserFrameResetSeq + 1 : s.browserFrameResetSeq,
    }))
  }

  const shouldFetchBrowserFrame = (openGen: number, frame: BrowserFrameSummary): boolean => {
    if (frame.png_byte_len <= 0) return false
    const key = browserFrameKey(openGen, frame)
    return activeBrowserFrameFetchKey !== key && !(loadedBrowserFrameKey === key && Boolean(get().browserFrameBlobUrl))
  }

  const probeBrowserCleanupState = async (
    attempt: BrowserAttempt,
    client: HexClient,
    preserveReadyAsUnknown: boolean,
  ): Promise<void> => {
    try {
      const probe = await client.query({
        op: 'get_browser_frame_summary',
        session_id: attempt.sessionId,
      })
      if (probe.op === 'browser_frame_summary' && probe.state === 'closed') {
        attempt.closeOutcome = 'confirmed'
        attempt.finalCloseState = 'closed'
        return
      }
      if (probe.op === 'browser_frame_summary') {
        // Never pair `browserSessionId: null` with `'ready'`, `'opening'`, or `'closing'`;
        // any non-`'closed'` teardown probe settles fail-closed to `'quarantined_cleanup_unconfirmed'`
        // so Reopen stays clickable to re-probe once daemon finishes draining.
        attempt.closeOutcome = preserveReadyAsUnknown && probe.state === 'ready' ? 'unknown' : 'quarantined'
        attempt.finalCloseState = 'quarantined_cleanup_unconfirmed'
        return
      }
      attempt.closeOutcome = 'quarantined'
      attempt.finalCloseState = 'quarantined_cleanup_unconfirmed'
    } catch {
      attempt.closeOutcome = 'quarantined'
      attempt.finalCloseState = 'quarantined_cleanup_unconfirmed'
    }
  }

  const runRawBrowserCloseRpc = async (
    attempt: BrowserAttempt,
    client: HexClient,
  ): Promise<BrowserCloseOutcome> => {
    try {
      const res = await client.command({
        op: 'close_browser_session',
        session_id: attempt.sessionId,
      })
      if (res.op === 'browser_session_closed') {
        if (res.state === 'closed' && res.cleanup === 'confirmed') {
          attempt.observedConfirmedCleanup = true
          attempt.closeOutcome = 'confirmed'
          attempt.finalCloseState = 'closed'
        } else {
          // Fail-closed: unconfirmed cleanup or quarantine MUST NOT auto-replay Close or release queued Reopen.
          attempt.observedQuarantined = true
          attempt.closeOutcome = 'quarantined'
          attempt.finalCloseState = 'quarantined_cleanup_unconfirmed'
        }
        return attempt.closeOutcome
      }
      attempt.closeOutcome = 'unknown'
      return attempt.closeOutcome
    } catch (err) {
      const normalized = normalizeProtocolError(err)
      if (normalized.code === 'browser_unavailable') {
        // Preemptive close before daemon saw Opening/Active: explicitly NOT reclaimed yet.
        attempt.closeOutcome = 'not_closed_preemptive'
        attempt.finalCloseState = 'closed'
        return attempt.closeOutcome
      }
      // `unknown_side_effect_in_flight` or any non-`browser_unavailable` error:
      // NEVER blindly replay close_browser_session and NEVER probe before `openPromise` settles.
      attempt.closeOutcome = 'unknown'
      return attempt.closeOutcome
    }
  }

  const teardownBrowserAttempt = (attempt: BrowserAttempt, clientOverride?: HexClient): Promise<void> => {
    if (attempt.closeRequested) {
      return attempt.teardownPromise ?? attempt.closePromise ?? pendingBrowserTeardown ?? Promise.resolve()
    }
    attempt.closeRequested = true
    const isCurrent = currentBrowserAttempt === attempt

    if (isCurrent) {
      browserOpenGen += 1
      browserOpGen += 1
      invalidateBrowserSurface({ clearFrame: true, clearOpenError: true, bumpResetSeq: true })
    }

    const dropAttemptSubscription = async (): Promise<void> => {
      const subToDrop =
        attempt.sub ??
        (subRegistry.browserSub && (!attempt.sessionId || subRegistry.browserSubSessionId === attempt.sessionId)
          ? subRegistry.browserSub
          : null)
      attempt.sub = null
      if (subToDrop) {
        if (subRegistry.browserSub === subToDrop) {
          subRegistry.browserSub = null
          subRegistry.browserSubSessionId = null
        }
        await subToDrop.unsubscribe().catch(() => {})
      }
    }

    // Case A — Close before `open_browser_session` was dispatched: 0 Close RPCs, unsubscribe immediately.
    if (!attempt.openRpcDispatched) {
      attempt.observedConfirmedCleanup = true
      attempt.closeOutcome = 'confirmed'
      attempt.finalCloseState = 'closed'
      if (isCurrent) {
        currentBrowserAttempt = null
        set({
          browserSessionId: null,
          browserLifecycle: 'closed',
          browserClosingPending: false,
          browserFrame: null,
          browserLastDraft: null,
          browserDiagnostics: null,
        })
      }
      const unsubPromise = dropAttemptSubscription()
      attempt.teardownPromise = unsubPromise
      return unsubPromise
    }

    // Case B — Close after `open_browser_session` was dispatched:
    // Keep `browser_status` subscribed while draining so we observe authoritative
    // `state: 'closed', cleanup: 'confirmed'` vs `quarantined_cleanup_unconfirmed` / `cleanup: 'unknown'`.
    if (isCurrent) {
      set({
        browserLifecycle: 'closing',
        browserClosingPending: true,
        browserFrame: null,
        browserLastDraft: null,
        browserDiagnostics: null,
      })
    }

    const targetClient = clientOverride ?? attempt.client
    const closePromise = runRawBrowserCloseRpc(attempt, targetClient).then(() => {})
    attempt.closePromise = closePromise

    const prevTeardown = pendingBrowserTeardown
    const teardown: Promise<void> = (async () => {
      // Mandatory gate (Addendum v2): await BOTH `closePromise` AND `openPromise` (`openSettled === true`)
      // before inspecting cleanup state or unblocking any queued Reopen.
      await Promise.allSettled([
        prevTeardown ?? Promise.resolve(),
        closePromise,
        attempt.openPromise ?? Promise.resolve(),
      ])

      const reconcileUnknownAfterBothSettled = async (): Promise<void> => {
        if (attempt.observedQuarantined) {
          attempt.closeOutcome = 'quarantined'
          attempt.finalCloseState = 'quarantined_cleanup_unconfirmed'
          return
        }
        if (attempt.observedConfirmedCleanup) {
          attempt.closeOutcome = 'confirmed'
          attempt.finalCloseState = 'closed'
          return
        }
        if (attempt.openSucceeded) {
          // Both Close and Open settled; ONLY `'closed'` proves post-Open teardown completed.
          await probeBrowserCleanupState(attempt, targetClient, true)
          return
        }
        if (attempt.openErrorCode === 'unknown_side_effect_in_flight') {
          attempt.closeOutcome = 'quarantined'
          attempt.finalCloseState = 'quarantined_cleanup_unconfirmed'
          return
        }
        await probeBrowserCleanupState(attempt, targetClient, false)
      }

      if (attempt.observedQuarantined) {
        attempt.closeOutcome = 'quarantined'
        attempt.finalCloseState = 'quarantined_cleanup_unconfirmed'
      } else if (attempt.observedConfirmedCleanup) {
        attempt.closeOutcome = 'confirmed'
        attempt.finalCloseState = 'closed'
      } else if (attempt.closeOutcome === 'not_closed_preemptive') {
        if (attempt.openSucceeded) {
          // Strict 4-way compensating Close gate:
          // Dispatch ONE fresh independent Close ONLY when:
          //   1. late same-gen Open resolved `browser_session_opened` (`openSucceeded`),
          //   2. attempt was cancelled/closed (`closeRequested`),
          //   3. prior Close returned preemptive `browser_unavailable` (`not_closed_preemptive`), AND
          //   4. NO newer generation has dispatched `open_browser_session` on daemon.
          const newerGenAlreadyDispatchedOpen = Boolean(
            currentBrowserAttempt &&
              currentBrowserAttempt.gen !== attempt.gen &&
              currentBrowserAttempt.openRpcDispatched,
          )
          if (get().client === targetClient && !newerGenAlreadyDispatchedOpen) {
            const compOutcome = await runRawBrowserCloseRpc(attempt, targetClient)
            if (compOutcome === 'unknown' || compOutcome === 'not_closed_preemptive') {
              await reconcileUnknownAfterBothSettled()
            }
          } else {
            attempt.closeOutcome = 'quarantined'
            attempt.finalCloseState = 'quarantined_cleanup_unconfirmed'
          }
        } else if (attempt.openErrorCode === 'unknown_side_effect_in_flight') {
          attempt.closeOutcome = 'quarantined'
          attempt.finalCloseState = 'quarantined_cleanup_unconfirmed'
        } else {
          // Open definitively failed (not unknown) AND preemptive Close saw no live session -> closed.
          attempt.closeOutcome = 'confirmed'
          attempt.finalCloseState = 'closed'
        }
      } else if (attempt.closeOutcome === 'unknown') {
        await reconcileUnknownAfterBothSettled()
      }

      await dropAttemptSubscription()

      if (pendingBrowserTeardown === attempt.teardownPromise) {
        pendingBrowserTeardown = null
      }
      if (attempt.closeOutcome === 'confirmed') {
        unconfirmedBrowserCleanupBySession.delete(attempt.sessionId)
      } else {
        unconfirmedBrowserCleanupBySession.set(attempt.sessionId, attempt.finalCloseState)
      }
      if (!currentBrowserAttempt || currentBrowserAttempt.gen === attempt.gen) {
        if (currentBrowserAttempt === attempt) {
          currentBrowserAttempt = null
        }
        set({
          browserSessionId: null,
          browserLifecycle: attempt.finalCloseState,
          browserClosingPending: false,
        })
      }
    })()

    attempt.teardownPromise = teardown
    pendingBrowserTeardown = teardown
    return teardown
  }

  const applyCuaGlobalSnapshot = (snapshot: CuaGlobalSnapshot) => {
    set((s) => {
      const preferred =
        (s.activeSessionId
          ? snapshot.active_runs.find((r) => r.session_id === s.activeSessionId)
          : undefined) ??
        snapshot.active_runs[0] ??
        null
      const bySession = new Map(snapshot.active_runs.map((r) => [r.session_id, r.state]))
      return {
        cuaGlobalSnapshot: snapshot,
        cuaSnapshot: snapshot.active_run_count > 0 ? preferred : null,
        sessions: s.sessions.map((sess) => ({
          ...sess,
          active_cua_state: bySession.get(sess.session_id) ?? null,
        })),
      }
    })
  }

  const finalizeComposeDraftCancelled = (draftId: DraftId) => {
    const alreadyCancelled = get().cancelledDraftIds.has(draftId)
    if (subRegistry.draftSub && subRegistry.draftSubDraftId === draftId) {
      const prev = subRegistry.draftSub
      subRegistry.draftSub = null
      subRegistry.draftSubDraftId = null
      void prev.unsubscribe().catch(() => {})
    }
    set((s) => {
      const nextCancelled = new Set(s.cancelledDraftIds)
      nextCancelled.add(draftId)
      const isActiveDraft = s.composeDraftId === draftId || s.composeDraft?.draft_id === draftId
      if (alreadyCancelled && !isActiveDraft) {
        return {
          cancelledDraftIds: nextCancelled,
          composeCancelling: false,
        }
      }
      return {
        cancelledDraftIds: nextCancelled,
        composeDraft: isActiveDraft ? null : s.composeDraft,
        composeDraftId: isActiveDraft ? null : s.composeDraftId,
        composeLoading: isActiveDraft ? false : s.composeLoading,
        composeCancelling: false,
        // user_cancelled is a neutral terminal state, NEVER a red composeError!
        composeError: isActiveDraft ? null : s.composeError,
        composeCancelled: isActiveDraft ? true : s.composeCancelled,
      }
    })
  }

  const bindClientHandlers = (client: HexClient) => {
    client.setResyncHandler(async (notice: ResyncNotice) => {
      if (get().client !== client) return
      // Invalidate any in-flight browser chunk reads & revoke previous Blob URL on resync/epoch change.
      invalidateBrowserSurface({ clearFrame: true, bumpOpenGen: true, bumpResetSeq: true })
      const activeSessionId = get().activeSessionId
      const [boundWsRes, sessRes, backendsRes, debugRes, cuaGlobalRes, chainsRes, botsRes, activeSessRes] = await Promise.all([
        client.query({ op: 'list_bound_workspaces' }).catch(() => null),
        client.query({ op: 'list_sessions', search: null, limit: 100 }).catch(() => null),
        client.query({ op: 'list_backends', kind_filter: null }).catch(() => null),
        client.query({ op: 'debug_log_status' }).catch(() => null),
        client.query({ op: 'cua_global_snapshot' }).catch(() => null),
        client.query({ op: 'list_fallback_chains' }).catch(() => null),
        client.query({ op: 'list_bots' }).catch(() => null),
        activeSessionId
          ? client.query({ op: 'load_session', session_id: activeSessionId, since_seq: null, limit: null }).catch(() => null)
          : Promise.resolve(null),
      ])
      if (get().client !== client) return

      set((s) => {
        const nextSnapshots = { ...s.snapshots }
        const nextLiveTurns = { ...s.liveTurns }
        const nextSessions = sessRes && sessRes.op === 'session_list' ? sessRes.sessions : s.sessions
        const nextBots = botsRes && botsRes.op === 'bot_list' ? botsRes.bots : s.bots
        const nextChains = chainsRes && chainsRes.op === 'fallback_chain_list' ? chainsRes.chains : s.fallbackChains
        let nextCuaGlobal = s.cuaGlobalSnapshot
        let nextCua = s.cuaSnapshot
        if (activeSessionId && activeSessRes && activeSessRes.op === 'session_loaded') {
          nextSnapshots[activeSessionId] = activeSessRes.snapshot
          delete nextLiveTurns[activeSessionId]
          if (activeSessRes.snapshot.active_cua !== undefined) {
            nextCua = activeSessRes.snapshot.active_cua ?? nextCua
          }
        }
        if (cuaGlobalRes && cuaGlobalRes.op === 'cua_global_snapshot') {
          nextCuaGlobal = cuaGlobalRes.snapshot
          const preferred =
            (activeSessionId
              ? cuaGlobalRes.snapshot.active_runs.find((r) => r.session_id === activeSessionId)
              : undefined) ??
            cuaGlobalRes.snapshot.active_runs[0] ??
            null
          nextCua = cuaGlobalRes.snapshot.active_run_count > 0 ? preferred : null
        }
        const nextOverrides = pruneInvalidOverrides(
          s.overrideBackendBySession,
          nextSessions,
          nextSnapshots,
          nextBots,
          s.groups,
          nextChains,
        )
        return {
          daemonInstanceEpoch: notice.daemonInstanceEpoch ?? client.getDaemonInstanceEpoch(),
          boundWorkspaces:
            boundWsRes && boundWsRes.op === 'bound_workspaces'
              ? dedupeBoundWorkspaces(boundWsRes.workspaces)
              : s.boundWorkspaces,
          boundWorkspacesLoaded:
            boundWsRes && boundWsRes.op === 'bound_workspaces' ? true : s.boundWorkspacesLoaded,
          sessions: nextSessions,
          bots: nextBots,
          fallbackChains: nextChains,
          overrideBackendBySession: nextOverrides,
          backends: backendsRes && backendsRes.op === 'backend_list' ? backendsRes.backends : s.backends,
          debugLogStatus: debugRes && debugRes.op === 'debug_log_status' ? debugRes.status : s.debugLogStatus,
          snapshots: nextSnapshots,
          liveTurns: nextLiveTurns,
          cuaGlobalSnapshot: nextCuaGlobal,
          cuaSnapshot: nextCua,
        }
      })
    })

    client.setHostErrorHandler((error, requestId) => {
      if (get().client !== client) return
      if (error.code === 'cua_unsupported') {
        const msg = i18n.t('cua.shortcutRegisterFailed', { message: error.message })
        const enriched: ProtocolError = { ...error, message: msg }
        // Fail-closed: NEVER alter cuaSnapshot.state when host reports shortcut registration failure!
        set({
          cuaError: enriched,
          cuaAnnouncement: msg,
          hostAlert: { error: enriched, requestId },
        })
        get().pushToast({ tone: 'err', text: msg, code: error.code })
        return
      }
      set({ hostAlert: { error, requestId } })
      pushErrorToast(error)
    })

    client.setHostCommandAckHandler((result) => {
      if (get().client !== client) return
      if (result.op === 'cua_emergency_stopped') {
        get().applyCuaEmergencyStopAck(result.ack, 'host_hotkey')
      }
    })

    client.setWorkspaceBoundHandler(async (scope) => {
      if (get().client !== client) return
      await get().applyHostBoundWorkspace(scope)
    })

    let lastNavigateKey = ''
    let lastNavigateAt = 0
    client.setNavigateHandler?.(async (ev) => {
      if (get().client !== client) return
      // Focus-only navigation; safely ignore rapid duplicate or stale targets and NEVER auto-approve.
      const navKey = `${ev.target_kind}:${ev.target_id}`
      const now = Date.now()
      if (navKey === lastNavigateKey && now - lastNavigateAt < 250) return
      lastNavigateKey = navKey
      lastNavigateAt = now
      if (ev.target_kind === 'session') {
        const exists = get().sessions.some((s) => s.session_id === ev.target_id)
        if (!exists) return
        get().setActiveView('chat')
        await get().selectSession(ev.target_id)
      } else if (ev.target_kind === 'needs_you') {
        get().setActiveView('needs-you')
        await get().refreshNeedsYou(null)
      }
    })

    // Frozen R5 no-duplication contract: hex://attachments is strictly for native drag-in drops.
    client.setAttachmentsHandler?.((batch) => {
      if (get().client !== client) return
      get().stageDesktopAttachmentBatch(batch)
    })

    client.setMediaBatchStartedHandler?.((ev) => {
      if (get().client !== client) return
      get().setActiveMediaBatchId(ev.batch_id)
    })
  }

  const inFlightSnapshotRefreshes = new Map<SessionId, Promise<CanonicalSessionSnapshot | null>>()

  const initialClient = createHexClient()
  bindClientHandlers(initialClient)

  return {
    ...themeSlice(
      (partial) => set(partial),
      () => get().themePref,
    ),
    ...createW3Slice(
      (partial) => set(partial),
      () => get(),
    ),

    client: initialClient,
    connected: false,
    connectionError: null,
    bootstrapping: false,
    daemonInstanceEpoch: null,
    hostAlert: null,

    activeView: 'chat',
    sidebarWidth: SIDEBAR_DEFAULT_WIDTH,
    sidebarCollapsed: false,
    sidecarOpen: false,
    sidecarWidth: SIDECAR_DEFAULT_WIDTH,
    sidecarFullWidth: false,
    focusMode: false,
    commandPaletteOpen: false,
    settingsOpen: false,
    composerFocusSeq: 0,

  sidecarTab: 'browser',
  browserAnnotateMode: false,
  browserDevToolsOpen: false,
  browserUrl: 'http://localhost:1420/demo-app',
  browserSessionId: null,
  browserAttemptGen: 0,
  browserClosingPending: false,
  browserLifecycle: 'closed',
  browserFrame: null,
  browserFrameBlobUrl: null,
  browserFrameLoading: false,
  browserFrameError: null,
  browserLastOpenError: null,
  browserFrameResetSeq: 0,
  browserDiagnostics: null,
  browserLastDraft: null,

  worktreesByScope: {},
  reclaimingWorktreeIds: {},
  worktreeReclaimNotice: null,
  githubSummaryByScope: {},
  githubLoading: false,
  pendingHookPlan: null,
  lastHookOutcome: null,
  workspacePopoverRequestSeq: 0,

  mcpServers: [],
  mcpControllingId: null,
  skillManifests: [],
  skillBindings: [],
  skillUpdatingKey: null,

  ptyDrawerOpen: false,
  ptySession: null,
  ptyChunks: [],
  ptyOscEvents: [],
  ptyBackpressure: null,
  ptyExited: null,

  upgradeStatus: null,
  recoveryQueue: null,
  resolvingCheckpointKey: null,

  boundWorkspaces: [],
  boundWorkspacesLoaded: false,
  pickingWorkspace: false,
  unbindingWorkspaceId: null,
  sessions: [],
  activeSessionId: null,
  sessionSearch: '',
  includeArchivedSessions: false,
  snapshots: {},
  liveTurns: {},
  sessionErrors: {},
  draftsBySession: readPersistedDrafts(),
  pastedSnippetsBySession: {},
  attachmentsBySession: {},
  overrideBackendBySession: {},

  bots: [],
  groups: [],
  fallbackChains: [],
  memories: [],
  selectedBotId: null,
  selectedGroupId: null,
  composeDraft: null,
  composeDraftId: null,
  composeLoading: false,
  composeCancelling: false,
  composeCancelled: false,
  composeError: null,
  cancelledDraftIds: new Set(),
  soulPolishPreview: null,

  backends: [],
  backendFilter: null,
  probingBackends: false,
  usageWindow: 'twenty_four_hours',
  usageDimension: 'backend_model',
  usageReport: null,
  usageMicroCard: null,
  lastExport: null,

    cuaGlobalSnapshot: null,
    cuaSnapshot: null,
    cuaError: null,
    cuaAnnouncement: '',
    lastCuaStopAck: null,
    lastCuaStopSource: null,

    debugLogStatus: null,
    debugLogLoading: false,
    debugLogToggling: false,
    debugLogExporting: null,
    debugLogClearing: null,
    lastDebugBundleExport: null,
    debugBundleEmptyNotice: false,

    toasts: [],
    confirmReq: null,

    setClient: async (client) => {
      if (currentBrowserAttempt) {
        currentBrowserAttempt.closeRequested = true
      }
      currentBrowserAttempt = null
      pendingBrowserTeardown = null
      unconfirmedBrowserCleanupBySession.clear()
      invalidateBrowserSurface({ clearFrame: true, clearOpenError: true, bumpOpenGen: true, bumpResetSeq: true })
      await cleanupSubscriptions()
      const prevClient = get().client
      prevClient.setResyncHandler(null)
      prevClient.setHostErrorHandler(null)
      prevClient.setHostCommandAckHandler(null)
      prevClient.setWorkspaceBoundHandler(null)
      prevClient.setNavigateHandler?.(null)
      prevClient.setAttachmentsHandler?.(null)
      prevClient.setMediaBatchStartedHandler?.(null)
      inFlightSnapshotRefreshes.clear()
      get().revokeAllMediaUrls()
      await prevClient.dispose().catch(() => {})
      bindClientHandlers(client)
      sessionLoadToken += 1
      set({
        client,
        connected: false,
        connectionError: null,
        daemonInstanceEpoch: null,
        hostAlert: null,
        boundWorkspaces: [],
        boundWorkspacesLoaded: false,
        pickingWorkspace: false,
        unbindingWorkspaceId: null,
        sessions: [],
        activeSessionId: null,
        snapshots: {},
        liveTurns: {},
        sessionErrors: {},
        draftsBySession: {},
        pastedSnippetsBySession: {},
        attachmentsBySession: {},
        overrideBackendBySession: {},
        bots: [],
        groups: [],
        fallbackChains: [],
        memories: [],
        backends: [],
        usageReport: null,
        usageMicroCard: null,
        cuaGlobalSnapshot: null,
        cuaSnapshot: null,
        cuaError: null,
        cuaAnnouncement: '',
        lastCuaStopAck: null,
        lastCuaStopSource: null,
        debugLogStatus: null,
        debugLogLoading: false,
        debugLogToggling: false,
        debugLogExporting: null,
        debugLogClearing: null,
        lastDebugBundleExport: null,
        debugBundleEmptyNotice: false,
        composeDraft: null,
        composeDraftId: null,
        composeLoading: false,
        composeCancelling: false,
        composeCancelled: false,
        composeError: null,
        cancelledDraftIds: new Set(),
        soulPolishPreview: null,
        sidecarTab: 'browser',
        browserSessionId: null,
        browserAttemptGen: 0,
        browserClosingPending: false,
        browserLifecycle: 'closed',
        browserFrame: null,
        browserFrameBlobUrl: null,
        browserFrameLoading: false,
        browserFrameError: null,
        browserLastOpenError: null,
        browserDiagnostics: null,
        browserLastDraft: null,
        worktreesByScope: {},
        reclaimingWorktreeIds: {},
        worktreeReclaimNotice: null,
        githubSummaryByScope: {},
        githubLoading: false,
        pendingHookPlan: null,
        lastHookOutcome: null,
        mcpServers: [],
        mcpControllingId: null,
        skillManifests: [],
        skillBindings: [],
        skillUpdatingKey: null,
        ptyDrawerOpen: false,
        ptySession: null,
        ptyChunks: [],
        ptyOscEvents: [],
        ptyBackpressure: null,
        ptyExited: null,
        upgradeStatus: null,
        recoveryQueue: null,
        resolvingCheckpointKey: null,
      })
    },

    bootstrap: async () => {
      const { client } = get()
      bindClientHandlers(client)
      set({ bootstrapping: true, connectionError: null })
      try {
        await cleanupSubscriptions()
        // Attach host listeners (hex://server-frame & hex://workspace-bound) before subscribing.
        await client.ensureListenerReady?.()
        // Connection readiness probe strictly via protocol_info (no undefined events).
        const protoRes = await client.query({ op: 'protocol_info' })
        const daemonEpoch = protoRes.op === 'protocol_info' ? protoRes.info.daemon_instance_epoch : null

        // Subscribe global streams with monotonic never-reused subscriptionIds allocated by transport.
        // W1W-RECHECK Defect 3: subscribe to `cua_global_status` (NOT single-run `cua_status`, which
        // emits NotFound when idle and can drop future active CUA runs).
        const [usageSub, backendSub, cuaSub] = await Promise.all([
          client.subscribe(
            { kind: 'usage_micro_card' },
            {
              onEvent: (payload) => {
                if (payload.channel === 'usage_micro_card') {
                  set({ usageMicroCard: payload.tick })
                }
              },
            },
            { sinceSeq: null },
          ),
          client.subscribe(
            { kind: 'backend_status' },
            {
              onEvent: (payload) => {
                if (payload.channel === 'backend_updated') {
                  set((s) => {
                    const idx = s.backends.findIndex((b) => b.backend_id === payload.backend.backend_id)
                    const next = [...s.backends]
                    if (idx >= 0) next[idx] = payload.backend
                    else next.push(payload.backend)
                    return { backends: next }
                  })
                }
              },
            },
            { sinceSeq: null },
          ),
          client.subscribe(
            { kind: 'cua_global_status' },
            {
              onEvent: (payload) => {
                if (payload.channel === 'cua_global_status') {
                  applyCuaGlobalSnapshot(payload.snapshot)
                } else if (payload.channel === 'cua_updated') {
                  set({ cuaSnapshot: payload.snapshot })
                }
              },
              onError: (error) => {
                // Idle `not_found` MUST NEVER terminate/unregister the global CUA subscription or
                // surface a false failure alert; keep the subscription alive for future active runs.
                if (error.code === 'not_found') return
                set({ cuaError: error })
              },
            },
            { sinceSeq: null },
          ),
        ])
        subRegistry.global = [usageSub, backendSub, cuaSub]

        // Subscribe optional Wave 3 real-time streams (quota_windows, keep_awake, service_events) non-fatally.
        const w3Subs = await Promise.all([
          client
            .subscribe(
              { kind: 'quota_windows', backend_id: null },
              {
                onEvent: (payload) => {
                  if (payload.channel === 'quota_windows_changed') {
                    set({ quotaWindows: payload.windows, quotaObservedAtMs: payload.observed_at_ms })
                  }
                },
              },
              { sinceSeq: null },
            )
            .catch(() => null),
          client
            .subscribe(
              { kind: 'keep_awake' },
              {
                onEvent: (payload) => {
                  if (payload.channel === 'keep_awake_changed') {
                    set({ keepAwakeState: payload.state })
                  }
                },
              },
              { sinceSeq: null },
            )
            .catch(() => null),
          client
            .subscribe(
              { kind: 'service_events' },
              {
                onEvent: (payload) => {
                  if (payload.channel === 'service_changed') {
                    void get().refreshServices()
                  }
                },
              },
              { sinceSeq: null },
            )
            .catch(() => null),
        ])
        for (const sub of w3Subs) {
          if (sub) subRegistry.global.push(sub)
        }

        const [
          boundWsRes,
          sessRes,
          botsRes,
          groupsRes,
          chainsRes,
          backendsRes,
          memRes,
          usageRes,
          cuaGlobalRes,
          debugRes,
          mcpRes,
          skillsRes,
          upgradeRes,
          recoveryRes,
        ] = await Promise.all([
          client.query({ op: 'list_bound_workspaces' }).catch(() => null),
          client.query({ op: 'list_sessions', search: null, limit: 100 }),
          client.query({ op: 'list_bots' }),
          client.query({ op: 'list_groups' }),
          client.query({ op: 'list_fallback_chains' }),
          client.query({ op: 'list_backends', kind_filter: null }),
          client.query({ op: 'query_memories', scope: null, search: null, include_tombstoned: false }),
          client.query({
            op: 'get_usage_report',
            window: get().usageWindow,
            dimension: get().usageDimension,
          }),
          client.query({ op: 'cua_global_snapshot' }).catch(() => null),
          client.query({ op: 'debug_log_status' }).catch(() => null),
          client.query({ op: 'list_mcp_servers', workspace_scope_id: null }).catch(() => null),
          client.query({ op: 'list_skills', workspace_scope_id: null, bot_id: null }).catch(() => null),
          client.query({ op: 'get_upgrade_status' }).catch(() => null),
          client.query({ op: 'list_recovery_checkpoints', include_terminal: false }).catch(() => null),
        ])

        const boundWorkspacesLoaded = Boolean(boundWsRes && boundWsRes.op === 'bound_workspaces')
        const boundWorkspaces =
          boundWsRes && boundWsRes.op === 'bound_workspaces' ? dedupeBoundWorkspaces(boundWsRes.workspaces) : []
        const sessions = sessRes.op === 'session_list' ? sessRes.sessions : []
        const bots = botsRes.op === 'bot_list' ? botsRes.bots : []
        const groups = groupsRes.op === 'group_list' ? groupsRes.groups : []
        const fallbackChains = chainsRes.op === 'fallback_chain_list' ? chainsRes.chains : []
        const backends = backendsRes.op === 'backend_list' ? backendsRes.backends : []
        const memories = memRes.op === 'memory_list' ? memRes.entries : []
        const usageReport = usageRes.op === 'usage_report' ? usageRes.report : null
        const debugLogStatus = debugRes && debugRes.op === 'debug_log_status' ? debugRes.status : null
        const mcpServers = mcpRes && mcpRes.op === 'mcp_server_list' ? mcpRes.servers : []
        const skillManifests = skillsRes && skillsRes.op === 'skill_catalog' ? skillsRes.manifests : []
        const skillBindings = skillsRes && skillsRes.op === 'skill_catalog' ? skillsRes.bindings : []
        const upgradeStatus = upgradeRes && upgradeRes.op === 'upgrade_status' ? upgradeRes.status : null
        const recoveryQueue = recoveryRes && recoveryRes.op === 'recovery_checkpoint_list' ? recoveryRes.queue : null
        const cuaGlobalSnapshot =
          cuaGlobalRes && cuaGlobalRes.op === 'cua_global_snapshot' ? cuaGlobalRes.snapshot : null
        const initialCuaRun =
          cuaGlobalSnapshot && cuaGlobalSnapshot.active_run_count > 0
            ? cuaGlobalSnapshot.active_runs[0] ?? null
            : null

        set({
          connected: true,
          bootstrapping: false,
          daemonInstanceEpoch: daemonEpoch,
          boundWorkspaces,
          boundWorkspacesLoaded,
          sessions,
          bots,
          groups,
          fallbackChains,
          backends,
          memories,
          usageReport,
          cuaGlobalSnapshot,
          cuaSnapshot: initialCuaRun,
          debugLogStatus,
          mcpServers,
          skillManifests,
          skillBindings,
          upgradeStatus,
          recoveryQueue,
          selectedBotId: bots[0]?.bot_id ?? null,
          selectedGroupId: null,
        })

        void get().refreshW3Core()

        const initialSessionId = sessions[0]?.session_id
        if (initialSessionId) {
          await get().selectSession(initialSessionId)
        } else {
          const defaultTarget: SessionTarget = bots[0]
            ? { kind: 'direct_bot', bot_id: bots[0].bot_id }
            : { kind: 'direct_bot', bot_id: 'bot-architect' }
          await get().createNewSession(defaultTarget, { kind: 'unbound' })
        }
      } catch (err) {
        set({
          connected: false,
          bootstrapping: false,
          connectionError: normalizeProtocolError(err),
        })
      }
    },

    disposeTransport: async () => {
      if (currentBrowserAttempt) {
        currentBrowserAttempt.closeRequested = true
      }
      currentBrowserAttempt = null
      pendingBrowserTeardown = null
      unconfirmedBrowserCleanupBySession.clear()
      invalidateBrowserSurface({ clearFrame: true, clearOpenError: true, bumpOpenGen: true, bumpResetSeq: true })
      await cleanupSubscriptions()
      const client = get().client
      client.setResyncHandler(null)
      client.setHostErrorHandler(null)
      client.setHostCommandAckHandler(null)
      client.setWorkspaceBoundHandler(null)
      client.setNavigateHandler?.(null)
      client.setAttachmentsHandler?.(null)
      client.setMediaBatchStartedHandler?.(null)
      inFlightSnapshotRefreshes.clear()
      get().revokeAllMediaUrls()
      await client.dispose().catch(() => {})
    },

    clearHostAlert: () => set({ hostAlert: null }),

  setActiveView: (activeView) => {
    set((s) => ({
      activeView,
      toasts: s.toasts.filter((x) => x.tone !== 'err'),
    }))
    // Frozen R5 contract: clear notification sessionId to null when leaving session view; restore when returning.
    void get().syncNotificationContext(activeView === 'chat' ? get().activeSessionId : null)
  },
  setSidebarWidth: (sidebarWidth) => set({ sidebarWidth }),
  toggleSidebar: () => set((s) => ({ sidebarCollapsed: !s.sidebarCollapsed })),
  setSidebarCollapsed: (sidebarCollapsed) => set({ sidebarCollapsed }),
  toggleBrowserSidecar: () => {
    const nextOpen = !get().sidecarOpen
    set({ sidecarOpen: nextOpen })
    if (!nextOpen && get().browserSessionId) {
      void get().closeBrowserSession(get().browserSessionId)
    }
  },
  setSidecarOpen: (sidecarOpen) => {
    set({ sidecarOpen })
    if (!sidecarOpen && get().browserSessionId) {
      void get().closeBrowserSession(get().browserSessionId)
    }
  },
  setSidecarWidth: (sidecarWidth) => set({ sidecarWidth }),
  toggleSidecarFullWidth: () =>
    set((s) => ({
      sidecarOpen: true,
      sidecarFullWidth: !s.sidecarFullWidth,
    })),
  toggleFocusMode: () => set((s) => ({ focusMode: !s.focusMode })),
  setCommandPaletteOpen: (commandPaletteOpen) => set({ commandPaletteOpen }),
  setSettingsOpen: (settingsOpen) => {
    set({ settingsOpen })
    if (settingsOpen) {
      void get().refreshDebugLogStatus()
      void get().refreshUpgradeStatus()
      void get().refreshRecoveryCheckpoints(false)
    }
  },
  requestComposerFocus: () => set((s) => ({ composerFocusSeq: s.composerFocusSeq + 1 })),
  toggleBrowserAnnotateMode: () =>
    set((s) => ({
      sidecarOpen: true,
      sidecarTab: 'browser',
      browserAnnotateMode: !s.browserAnnotateMode,
    })),
  setBrowserAnnotateMode: (browserAnnotateMode) => set({ browserAnnotateMode }),
  toggleBrowserDevTools: () =>
    set((s) => ({
      sidecarOpen: true,
      sidecarTab: 'browser',
      browserDevToolsOpen: !s.browserDevToolsOpen,
    })),
  setBrowserUrl: (browserUrl) => set({ browserUrl }),
  setSidecarTab: (sidecarTab) => set({ sidecarTab }),

  openBrowserSession: async (sessionId, viewport = null) => {
    if (!sessionId || !sessionId.trim()) return
    const { client, browserSessionId: prevSessionId } = get()
    const prevAttempt = currentBrowserAttempt

    // Monotonic open generation fences out any delayed responses/errors from previous sessions or reopens.
    browserOpenGen += 1
    browserOpGen += 1
    const openGen = browserOpenGen

    const attempt: BrowserAttempt = {
      gen: openGen,
      sessionId,
      client,
      openRpcDispatched: false,
      openSettled: false,
      openSucceeded: false,
      openErrorCode: null,
      closeRequested: false,
      closeOutcome: 'pending',
      observedConfirmedCleanup: false,
      observedQuarantined: false,
      finalCloseState: 'closed',
      openPromise: null,
      closePromise: null,
      teardownPromise: null,
      sub: null,
    }
    currentBrowserAttempt = attempt

    // Revoke any previous Blob URL & cancel in-flight chunk reads immediately before switching/reopening.
    invalidateBrowserSurface({ clearFrame: true, clearOpenError: true, bumpResetSeq: true })

    const clampedViewport = viewport ? clampBrowserViewport(viewport) : null
    set({
      browserAttemptGen: openGen,
      browserSessionId: sessionId,
      browserLifecycle: 'opening',
      browserClosingPending: false,
      browserLastOpenError: null,
      browserLastDraft: null,
      browserDiagnostics: prevSessionId && prevSessionId !== sessionId ? null : get().browserDiagnostics,
    })

    // Tear down any prior live attempt synchronously so its close settles before our Open dispatches.
    if (prevAttempt && !prevAttempt.closeRequested) {
      void teardownBrowserAttempt(prevAttempt)
    }

    // Serialize behind any pending teardown (previous Close + any post-cancel Open compensating Close).
    const teardownToAwait = pendingBrowserTeardown
    const waitedOnTeardown = Boolean(teardownToAwait)
    if (teardownToAwait) {
      await teardownToAwait.catch(() => {})
    }
    if (attempt.closeRequested || openGen !== browserOpenGen || get().client !== client) return

    // Fail-closed gate: NEVER open over an unconfirmed prior cleanup for this session.
    const priorUnconfirmedOnSameSession =
      prevAttempt &&
      prevAttempt.sessionId === sessionId &&
      prevAttempt.openRpcDispatched &&
      prevAttempt.closeOutcome !== 'confirmed'
    const unconfirmedState = unconfirmedBrowserCleanupBySession.get(sessionId)
    if (priorUnconfirmedOnSameSession || (waitedOnTeardown && unconfirmedState)) {
      const blockedState =
        (priorUnconfirmedOnSameSession ? prevAttempt.finalCloseState : unconfirmedState) ??
        'quarantined_cleanup_unconfirmed'
      if (currentBrowserAttempt === attempt) {
        currentBrowserAttempt = null
      }
      set({
        browserSessionId: null,
        browserLifecycle: blockedState,
        browserClosingPending: false,
      })
      return
    }
    if (unconfirmedState) {
      // Subsequent Reopen after an earlier unconfirmed close: read-only probe first; only proceed when confirmed closed.
      try {
        const probe = await client.query({ op: 'get_browser_frame_summary', session_id: sessionId })
        if (attempt.closeRequested || openGen !== browserOpenGen || get().client !== client) return
        if (probe.op === 'browser_frame_summary' && probe.state === 'closed') {
          unconfirmedBrowserCleanupBySession.delete(sessionId)
        } else {
          // Fail-closed: never surface zombie `'ready'` or deadlocked `'opening'`/`'closing'` with `browserSessionId: null`.
          const blockedState: BrowserSessionLifecycleState = 'quarantined_cleanup_unconfirmed'
          unconfirmedBrowserCleanupBySession.set(sessionId, blockedState)
          if (currentBrowserAttempt === attempt) {
            currentBrowserAttempt = null
          }
          set({
            browserSessionId: null,
            browserLifecycle: blockedState,
            browserClosingPending: false,
          })
          return
        }
      } catch {
        if (attempt.closeRequested || openGen !== browserOpenGen || get().client !== client) return
        unconfirmedBrowserCleanupBySession.set(sessionId, 'quarantined_cleanup_unconfirmed')
        if (currentBrowserAttempt === attempt) {
          currentBrowserAttempt = null
        }
        set({
          browserSessionId: null,
          browserLifecycle: 'quarantined_cleanup_unconfirmed',
          browserClosingPending: false,
        })
        return
      }
    }

    try {
      // Always replace any prior subscription so the new onEvent closure binds to the current `openGen`.
      if (subRegistry.browserSub) {
        const prevSub = subRegistry.browserSub
        subRegistry.browserSub = null
        subRegistry.browserSubSessionId = null
        await prevSub.unsubscribe().catch(() => {})
      }
      if (attempt.closeRequested || openGen !== browserOpenGen || get().client !== client) return

      const sub = await client.subscribe(
        { kind: 'browser_status', session_id: sessionId },
        {
          onEvent: (payload) => {
            if (payload.channel !== 'browser_status') return
            if (payload.event.session_id !== sessionId) return
            const ev = payload.event

            // Record authoritative teardown / quarantine evidence even while draining `closeRequested`.
            // Initial pre-Open `state: 'closed', cleanup: null` MUST NOT set `observedConfirmedCleanup`.
            if (ev.state === 'quarantined_cleanup_unconfirmed' || ev.cleanup === 'unknown') {
              attempt.observedQuarantined = true
            } else if (ev.state === 'closed' && ev.cleanup === 'confirmed') {
              attempt.observedConfirmedCleanup = true
              unconfirmedBrowserCleanupBySession.delete(sessionId)
            }

            if (attempt.closeRequested || openGen !== browserOpenGen || get().browserSessionId !== sessionId) return
            const isInactive =
              ev.state === 'closed' ||
              ev.state === 'closing' ||
              ev.state === 'quarantined_cleanup_unconfirmed'
            if (isInactive) {
              invalidateBrowserSurface({ clearFrame: true, bumpResetSeq: true })
              set({ browserLifecycle: ev.state })
              return
            }
            if (ev.state === 'ready') {
              // W2-R2-FIX-UI (#8): when daemon publishes `latest_frame: null` (including `reason: 'capture_failed'`),
              // keep `browserLifecycle: 'ready'` and clear stale frame immediately — NEVER fall back to `prevFrame`.
              if (ev.latest_frame === null || ev.latest_frame === undefined) {
                invalidateBrowserSurface({ clearFrame: true, bumpResetSeq: false })
                set({ browserLifecycle: 'ready', browserFrame: null })
                return
              }
              set({
                browserLifecycle: 'ready',
                browserFrame: ev.latest_frame,
              })
              if (shouldFetchBrowserFrame(openGen, ev.latest_frame)) {
                void get().fetchBrowserFrameBlob(sessionId, ev.latest_frame)
              }
              return
            }
            set({
              browserLifecycle: ev.state,
              browserFrame: ev.latest_frame ?? null,
            })
          },
        },
        { sinceSeq: null },
      )
      if (attempt.closeRequested || openGen !== browserOpenGen || get().client !== client) {
        await sub.unsubscribe().catch(() => {})
        return
      }
      attempt.sub = sub
      subRegistry.browserSub = sub
      subRegistry.browserSubSessionId = sessionId

      let openRes!: Awaited<ReturnType<HexClient['command']>>
      let openErr: unknown = null
      let openThrew = false
      attempt.openRpcDispatched = true
      const openRpcPromise = (async () => {
        try {
          openRes = await client.command({
            op: 'open_browser_session',
            session_id: sessionId,
            viewport: clampedViewport,
          })
          attempt.openSettled = true
          attempt.openSucceeded = openRes.op === 'browser_session_opened'
        } catch (err) {
          attempt.openSettled = true
          attempt.openSucceeded = false
          attempt.openErrorCode = normalizeProtocolError(err).code
          openThrew = true
          openErr = err
        }
      })()
      attempt.openPromise = openRpcPromise
      await openRpcPromise

      if (attempt.closeRequested || openGen !== browserOpenGen || get().client !== client) {
        return
      }
      if (openThrew) {
        throw openErr
      }

      if (openRes.op === 'browser_session_opened') {
        set({ browserLifecycle: openRes.state, browserLastOpenError: null })
      }
      if (get().browserLifecycle !== 'ready') return

      const [frameRes, diagRes] = await Promise.all([
        client.query({ op: 'get_browser_frame_summary', session_id: sessionId }).catch(() => null),
        client.query({ op: 'get_browser_diagnostics', session_id: sessionId, limit: 128 }).catch(() => null),
      ])
      if (attempt.closeRequested || openGen !== browserOpenGen || get().client !== client) return

      let nextFrame = frameRes && frameRes.op === 'browser_frame_summary' ? (frameRes.frame ?? null) : null
      if (!nextFrame && get().browserLifecycle === 'ready') {
        const capRes = await client.command({ op: 'capture_browser_frame', session_id: sessionId }).catch(() => null)
        if (attempt.closeRequested || openGen !== browserOpenGen || get().client !== client) return
        if (capRes && capRes.op === 'browser_frame_captured') {
          nextFrame = capRes.frame
        }
      }
      const prevFrame = get().browserFrame
      const targetFrame = nextFrame ?? prevFrame
      set({
        browserFrame: targetFrame,
        browserDiagnostics:
          diagRes && diagRes.op === 'browser_diagnostics' ? diagRes.diagnostics : get().browserDiagnostics,
      })
      if (targetFrame && get().browserLifecycle === 'ready' && shouldFetchBrowserFrame(openGen, targetFrame)) {
        void get().fetchBrowserFrameBlob(sessionId, targetFrame)
      }
    } catch (err) {
      attempt.openSettled = true
      if (attempt.closeRequested || openGen !== browserOpenGen || get().client !== client) return
      if (currentBrowserAttempt === attempt) {
        currentBrowserAttempt = null
      }
      if (attempt.sub) {
        const prevSub = attempt.sub
        attempt.sub = null
        if (subRegistry.browserSub === prevSub) {
          subRegistry.browserSub = null
          subRegistry.browserSubSessionId = null
        }
        void prevSub.unsubscribe().catch(() => {})
      }
      const error = normalizeProtocolError(err)
      invalidateBrowserSurface({ clearFrame: true, bumpResetSeq: true })
      set({
        browserLifecycle: 'closed',
        browserClosingPending: false,
        browserLastOpenError: formatProtocolErrorMessage(error),
      })
      pushErrorToast(error)
    }
  },

  closeBrowserSession: async (explicitSessionId = null, expectedGen = null) => {
    if (expectedGen !== null) {
      if (!currentBrowserAttempt || currentBrowserAttempt.gen !== expectedGen) return
    }
    if (explicitSessionId !== null && currentBrowserAttempt && currentBrowserAttempt.sessionId !== explicitSessionId) {
      return
    }
    if (!currentBrowserAttempt) {
      const targetSessionId = explicitSessionId ?? get().browserSessionId
      if (subRegistry.browserSub && (!targetSessionId || subRegistry.browserSubSessionId === targetSessionId)) {
        const prev = subRegistry.browserSub
        subRegistry.browserSub = null
        subRegistry.browserSubSessionId = null
        await prev.unsubscribe().catch(() => {})
      }
      if (!explicitSessionId || get().browserSessionId === explicitSessionId) {
        invalidateBrowserSurface({ clearFrame: true, clearOpenError: true, bumpResetSeq: true })
        set({
          browserSessionId: null,
          browserLifecycle: 'closed',
          browserClosingPending: false,
          browserFrame: null,
          browserLastDraft: null,
          browserDiagnostics: null,
        })
      }
      return
    }

    const attempt = currentBrowserAttempt
    if (attempt.closeRequested) {
      return attempt.teardownPromise ?? attempt.closePromise ?? pendingBrowserTeardown ?? Promise.resolve()
    }
    return teardownBrowserAttempt(attempt)
  },

  fetchBrowserFrameBlob: async (sessionId, frame) => {
    const state = get()
    const client = state.client
    if (
      state.browserLifecycle !== 'ready' ||
      state.browserSessionId !== sessionId ||
      frame.frame_id.session_id !== sessionId ||
      frame.png_byte_len <= 0
    ) {
      return null
    }
    const openGen = browserOpenGen
    const epoch = state.daemonInstanceEpoch
    const fetchKey = browserFrameKey(openGen, frame)
    browserFrameFetchToken += 1
    const fetchToken = browserFrameFetchToken
    activeBrowserFrameFetchKey = fetchKey

    const prevUrl = state.browserFrameBlobUrl
    if (prevUrl) {
      revokeBrowserBlobUrl(prevUrl)
    }
    loadedBrowserFrameKey = null
    set({
      browserFrameBlobUrl: null,
      browserFrameLoading: true,
      browserFrameError: null,
    })

    const isFenceValid = () => {
      const cur = get()
      return (
        fetchToken === browserFrameFetchToken &&
        openGen === browserOpenGen &&
        cur.client === client &&
        cur.browserSessionId === sessionId &&
        cur.browserLifecycle === 'ready' &&
        cur.daemonInstanceEpoch === epoch &&
        isSameFrameId(cur.browserFrame?.frame_id, frame.frame_id)
      )
    }

    const chunks: Uint8Array[] = []
    let offset = 0
    let assembledBytes = 0
    let expectedTotal: number | null = null
    const maxIterations = Math.ceil(MAX_BROWSER_FRAME_TOTAL_BYTES / MAX_BROWSER_FRAME_CHUNK_BYTES) + 2

    try {
      for (let iter = 0; iter < maxIterations; iter += 1) {
        if (!isFenceValid()) return null
        const res = await client.query({
          op: 'read_browser_frame_chunk',
          session_id: sessionId,
          sequence: frame.frame_id.sequence,
          offset,
          max_bytes: MAX_BROWSER_FRAME_CHUNK_BYTES,
        })
        if (!isFenceValid()) return null

        if (
          res.op !== 'browser_frame_chunk' ||
          res.mime_type !== 'image/png' ||
          res.session_id !== sessionId ||
          res.sequence !== frame.frame_id.sequence ||
          res.offset !== offset ||
          !Number.isInteger(res.total_bytes) ||
          res.total_bytes <= 0 ||
          res.total_bytes > MAX_BROWSER_FRAME_TOTAL_BYTES
        ) {
          throw new Error(i18n.t('browser.frameLoadFailed'))
        }
        if (expectedTotal === null) {
          expectedTotal = res.total_bytes
        } else if (res.total_bytes !== expectedTotal) {
          throw new Error(i18n.t('browser.frameLoadFailed'))
        }

        const bytes = decodeBase64Strict(res.data_base64)
        if (!bytes) {
          throw new Error(i18n.t('browser.frameLoadFailed'))
        }
        chunks.push(bytes)
        assembledBytes += bytes.byteLength
        if (assembledBytes > expectedTotal) {
          throw new Error(i18n.t('browser.frameLoadFailed'))
        }

        if (res.done) {
          if (assembledBytes !== expectedTotal) {
            throw new Error(i18n.t('browser.frameLoadFailed'))
          }
          if (!isFenceValid()) return null
          const blob = new Blob(chunks as BlobPart[], { type: 'image/png' })
          const blobUrl = URL.createObjectURL(blob)
          if (!isFenceValid()) {
            revokeBrowserBlobUrl(blobUrl)
            return null
          }
          const latestPrev = get().browserFrameBlobUrl
          if (latestPrev && latestPrev !== blobUrl) {
            revokeBrowserBlobUrl(latestPrev)
          }
          if (activeBrowserFrameFetchKey === fetchKey) {
            activeBrowserFrameFetchKey = null
          }
          loadedBrowserFrameKey = fetchKey
          set({
            browserFrameBlobUrl: blobUrl,
            browserFrameLoading: false,
            browserFrameError: null,
          })
          return blobUrl
        }

        if (
          typeof res.next_offset !== 'number' ||
          !Number.isInteger(res.next_offset) ||
          res.next_offset <= offset ||
          res.next_offset > expectedTotal ||
          res.next_offset !== assembledBytes
        ) {
          throw new Error(i18n.t('browser.frameLoadFailed'))
        }
        offset = res.next_offset
      }
      throw new Error(i18n.t('browser.frameLoadFailed'))
    } catch (err) {
      if (activeBrowserFrameFetchKey === fetchKey) {
        activeBrowserFrameFetchKey = null
      }
      // Fail-silent when superseded by navigation, close, reopen, session switch, or epoch resync
      // (e.g. daemon returns NotFound for an evicted old sequence after reopen).
      if (!isFenceValid()) return null
      const msg =
        err instanceof Error && err.message === i18n.t('browser.frameLoadFailed')
          ? err.message
          : formatProtocolErrorMessage(normalizeProtocolError(err))
      const curPrev = get().browserFrameBlobUrl
      if (curPrev) {
        revokeBrowserBlobUrl(curPrev)
      }
      loadedBrowserFrameKey = null
      set({
        browserFrameBlobUrl: null,
        browserFrameLoading: false,
        browserFrameError: msg,
      })
      return null
    }
  },

  navigateBrowser: async (sessionId, action) => {
    const state = get()
    // Closed-session guard: NEVER dispatch navigate_browser when session is not ready.
    if (state.browserLifecycle !== 'ready' || state.browserSessionId !== sessionId) return
    const client = state.client
    const openGen = browserOpenGen
    browserOpGen += 1
    const opGen = browserOpGen

    // W2-R2-FIX-UI (#8): immediately clear BOTH stale browserFrame and Blob URL before dispatch
    // so post-navigation reads can never fall back to an evicted pre-navigation sequence.
    invalidateBrowserSurface({ clearFrame: true, bumpResetSeq: true })

    const safeAction: BrowserNavigationAction =
      action.kind === 'set_viewport'
        ? { kind: 'set_viewport', viewport: clampBrowserViewport(action.viewport) }
        : action

    try {
      await client.command({ op: 'navigate_browser', session_id: sessionId, action: safeAction })
      if (openGen !== browserOpenGen || opGen !== browserOpGen || get().client !== client) return
      // Daemon owns post-navigation auto-capture; NEVER call capture_browser_frame here.
      const [frameRes, diagRes] = await Promise.all([
        client.query({ op: 'get_browser_frame_summary', session_id: sessionId }).catch(() => null),
        client.query({ op: 'get_browser_diagnostics', session_id: sessionId, limit: 128 }).catch(() => null),
      ])
      if (openGen !== browserOpenGen || opGen !== browserOpGen || get().client !== client) return

      const summaryFrame =
        frameRes && frameRes.op === 'browser_frame_summary' ? (frameRes.frame ?? null) : null
      // `browserFrame` was cleared prior to dispatch, so any value here arrived AFTER navigation started.
      const streamFrame = get().browserFrame
      let nextFrame: BrowserFrameSummary | null = null
      if (summaryFrame && streamFrame) {
        nextFrame =
          streamFrame.frame_id.sequence > summaryFrame.frame_id.sequence
            ? streamFrame
            : summaryFrame
      } else {
        nextFrame = summaryFrame ?? streamFrame ?? null
      }

      if (nextFrame === null) {
        invalidateBrowserSurface({ clearFrame: true, bumpResetSeq: false })
        set((s) => ({
          browserFrame: null,
          browserDiagnostics:
            diagRes && diagRes.op === 'browser_diagnostics' ? diagRes.diagnostics : s.browserDiagnostics,
        }))
        return
      }

      set((s) => ({
        browserFrame: nextFrame,
        browserDiagnostics:
          diagRes && diagRes.op === 'browser_diagnostics' ? diagRes.diagnostics : s.browserDiagnostics,
      }))
      if (get().browserLifecycle === 'ready' && shouldFetchBrowserFrame(openGen, nextFrame)) {
        void get().fetchBrowserFrameBlob(sessionId, nextFrame)
      }
    } catch (err) {
      if (openGen !== browserOpenGen || get().client !== client) return
      pushErrorToast(normalizeProtocolError(err))
    }
  },

  captureBrowserFrame: async (sessionId) => {
    const state = get()
    if (state.browserLifecycle !== 'ready' || state.browserSessionId !== sessionId) return null
    const client = state.client
    const openGen = browserOpenGen
    try {
      const res = await client.command({ op: 'capture_browser_frame', session_id: sessionId })
      if (openGen !== browserOpenGen || get().client !== client) return null
      if (res.op === 'browser_frame_captured') {
        set({ browserFrame: res.frame })
        if (res.frame.png_byte_len > 0 && get().browserLifecycle === 'ready') {
          void get().fetchBrowserFrameBlob(sessionId, res.frame)
        }
        return res.frame
      }
      return null
    } catch (err) {
      if (openGen !== browserOpenGen || get().client !== client) return null
      pushErrorToast(normalizeProtocolError(err))
      return null
    }
  },

  refreshBrowserDiagnostics: async (sessionId) => {
    if (!sessionId || get().browserLifecycle !== 'ready' || get().browserSessionId !== sessionId) return
    const client = get().client
    const openGen = browserOpenGen
    try {
      const res = await client.query({ op: 'get_browser_diagnostics', session_id: sessionId, limit: 128 })
      if (openGen !== browserOpenGen || get().client !== client) return
      if (res.op === 'browser_diagnostics') {
        set({ browserDiagnostics: res.diagnostics })
      }
    } catch {
      // Ignore diagnostic refresh errors when session is not yet open.
    }
  },

  annotateBrowserElement: async (sessionId, frameId, point, userNote) => {
    const state = get()
    if (state.browserLifecycle !== 'ready' || state.browserSessionId !== sessionId) return null
    const client = state.client
    const openGen = browserOpenGen
    try {
      const res = await client.command({
        op: 'annotate_browser_element',
        session_id: sessionId,
        frame_id: frameId,
        point,
        user_note: userNote,
      })
      if (openGen !== browserOpenGen || get().client !== client) return null
      if (res.op === 'browser_element_annotated') {
        set({ browserLastDraft: res.draft })
        return res.draft
      }
      return null
    } catch (err) {
      if (openGen !== browserOpenGen || get().client !== client) return null
      pushErrorToast(normalizeProtocolError(err))
      return null
    }
  },

  dispatchBrowserInput: async (sessionId, action) => {
    const state = get()
    if (state.browserLifecycle !== 'ready' || state.browserSessionId !== sessionId) return false
    const client = state.client
    const openGen = browserOpenGen
    try {
      const res = await client.command({
        op: 'dispatch_browser_input',
        session_id: sessionId,
        action,
      })
      if (openGen !== browserOpenGen || get().client !== client) return false
      if (res.op === 'browser_input_dispatched') {
        return res.dispatched
      }
      return false
    } catch (err) {
      if (openGen !== browserOpenGen || get().client !== client) return false
      pushErrorToast(normalizeProtocolError(err))
      return false
    }
  },

  refreshWorktrees: async (workspaceScopeId) => {
    try {
      const res = await get().client.query({ op: 'list_worktrees', workspace_scope_id: workspaceScopeId })
      if (res.op === 'worktree_list') {
        set((s) => ({
          worktreesByScope: { ...s.worktreesByScope, [workspaceScopeId]: res.worktrees },
        }))
        return res.worktrees
      }
      return []
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return []
    }
  },

  createManagedWorktree: async (workspaceScopeId, branchName, baseRef = null) => {
    try {
      const res = await get().client.command({
        op: 'create_managed_worktree',
        workspace_scope_id: workspaceScopeId,
        branch_name: branchName,
        base_ref: baseRef,
        account_scope: null,
      })
      if (res.op === 'worktree_created') {
        set((s) => ({
          worktreesByScope: {
            ...s.worktreesByScope,
            [workspaceScopeId]: [...(s.worktreesByScope[workspaceScopeId] ?? []), res.worktree],
          },
          worktreeReclaimNotice: null,
        }))
        get().pushToast({ tone: 'ok', text: i18n.t('git.worktreeCreatedToast', { branch: res.worktree.branch_name }) })
        return res.worktree
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  switchWorktreeBranch: async (worktreeId, workspaceScopeId, branchName) => {
    try {
      const res = await get().client.command({
        op: 'switch_worktree_branch',
        worktree_id: worktreeId,
        branch_name: branchName,
      })
      if (res.op === 'worktree_switched') {
        set((s) => ({
          worktreesByScope: {
            ...s.worktreesByScope,
            [workspaceScopeId]: (s.worktreesByScope[workspaceScopeId] ?? []).map((w) =>
              w.worktree_id === worktreeId ? res.worktree : w,
            ),
          },
        }))
        get().pushToast({ tone: 'ok', text: i18n.t('git.worktreeSwitchedToast', { branch: res.worktree.branch_name }) })
        return res.worktree
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  reclaimManagedWorktree: async (worktreeId, workspaceScopeId, stage) => {
    if (stage !== undefined) {
      try {
        const res = await get().client.command({
          op: 'reclaim_managed_worktree',
          worktree_id: worktreeId,
          stage,
        })
        if (res.op === 'worktree_reclaimed') {
          set({ worktreeReclaimNotice: { workspaceScopeId, worktreeId, outcome: res.outcome } })
          if (res.outcome.kind === 'transitioned') {
            await get().refreshWorktrees(workspaceScopeId)
          }
          return res.outcome
        }
        return null
      } catch (err) {
        const error = normalizeProtocolError(err)
        pushErrorToast(error)
        return null
      }
    }

    // W2-R2-FIX-UI (#16 B2d): standard UI reclaim runs the three-stage serial state machine
    // (`begin_quiesce -> tombstone_to_trash -> complete_reap`) from the worktree's current phase.
    if (get().reclaimingWorktreeIds[worktreeId]) return null
    set((s) => ({
      reclaimingWorktreeIds: { ...s.reclaimingWorktreeIds, [worktreeId]: true },
    }))
    try {
      const wt = (get().worktreesByScope[workspaceScopeId] ?? []).find(
        (w) => w.worktree_id === worktreeId,
      )
      const lifecycleKind = wt?.lifecycle.kind ?? 'active'
      if (lifecycleKind === 'reaped' && wt) {
        await get().refreshWorktrees(workspaceScopeId)
        return { kind: 'transitioned', lifecycle: wt.lifecycle }
      }
      const stages: WorktreeReclaimStage[] =
        lifecycleKind === 'active'
          ? ['begin_quiesce', 'tombstone_to_trash', 'complete_reap']
          : lifecycleKind === 'quiescing'
            ? ['tombstone_to_trash', 'complete_reap']
            : lifecycleKind === 'tombstoned_in_trash'
              ? ['complete_reap']
              : []

      let anyTransitioned = false
      let lastOutcome: WorktreeReclaimOutcome | null = null
      for (const nextStage of stages) {
        try {
          const res = await get().client.command({
            op: 'reclaim_managed_worktree',
            worktree_id: worktreeId,
            stage: nextStage,
          })
          if (res.op === 'worktree_reclaimed') {
            set({ worktreeReclaimNotice: { workspaceScopeId, worktreeId, outcome: res.outcome } })
            if (res.outcome.kind !== 'transitioned') {
              if (anyTransitioned) {
                await get().refreshWorktrees(workspaceScopeId)
              }
              return res.outcome
            }
            anyTransitioned = true
            lastOutcome = res.outcome
            if (res.outcome.lifecycle.kind === 'reaped') {
              break
            }
          } else {
            if (anyTransitioned) {
              await get().refreshWorktrees(workspaceScopeId)
            }
            return null
          }
        } catch (err) {
          const error = normalizeProtocolError(err)
          pushErrorToast(error)
          if (anyTransitioned) {
            await get().refreshWorktrees(workspaceScopeId)
          }
          return null
        }
      }
      await get().refreshWorktrees(workspaceScopeId)
      return lastOutcome
    } finally {
      set((s) => {
        const next = { ...s.reclaimingWorktreeIds }
        delete next[worktreeId]
        return { reclaimingWorktreeIds: next }
      })
    }
  },

  clearWorktreeReclaimNotice: () => set({ worktreeReclaimNotice: null }),

  fetchGitHubSummary: async (
    workspaceScopeId,
    repository,
    query = { kind: 'pull_requests', page: 1 },
    priority = 'user_initiated',
  ) => {
    set({ githubLoading: true })
    try {
      const res = await get().client.query({
        op: 'fetch_git_hub_summary',
        account_scope: { host: 'github.com', account_id: 'hexagon-org' },
        repository,
        query,
        priority,
      })
      if (res.op === 'git_hub_summary') {
        set((s) => ({
          githubLoading: false,
          githubSummaryByScope: { ...s.githubSummaryByScope, [workspaceScopeId]: res.summary },
        }))
        return res.summary
      }
      set({ githubLoading: false })
      return null
    } catch (err) {
      set({ githubLoading: false })
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  prepareScmHookPlan: async (worktreeId, action, hooksEnabledByUser = true) => {
    try {
      const res = await get().client.command({
        op: 'prepare_scm_hook_plan',
        worktree_id: worktreeId,
        action,
        hooks_enabled_by_user: hooksEnabledByUser,
      })
      if (res.op === 'scm_hook_plan_prepared') {
        set({ pendingHookPlan: res.plan, lastHookOutcome: null })
        return res.plan
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  executeApprovedScmHook: async (plan) => {
    try {
      const state = get()
      // Wave 3 Tauri boundary: NEVER dispatch deprecated execute_approved_scm_hook in Tauri mode;
      // route strictly through daemon-issued authoritative NeedsYouEntry -> hex_native_command.
      if (state.client.mode === 'tauri') {
        const entry = state.needsYouEntries.find(
          (e) => e.detail.kind === 'hook_approval' && e.detail.summary.plan_id === plan.plan_id,
        )
        if (!entry) {
          get().pushToast({ tone: 'err', text: i18n.t('needsYou.missingAuthoritativeEntry') })
          return null
        }
        const status = await state.resolveNeedsYou(entry, { kind: 'approve' }, null)
        if (status === 'resolved') {
          const outcome: HookExecutionOutcome = {
            kind: 'executed_approved',
            plan_id: plan.plan_id,
            combined_digest: plan.combined_digest,
          }
          set({ pendingHookPlan: null, lastHookOutcome: outcome })
          return outcome
        }
        return null
      }
      const res = await state.client.command({
        op: 'execute_approved_scm_hook',
        plan_id: plan.plan_id,
        worktree_id: plan.worktree_id,
        expected_combined_digest: plan.combined_digest,
        verified_identities: plan.hooks.map((h) => h.identity),
        hooks_enabled_by_user: plan.hooks_enabled_by_user,
      })
      if (res.op === 'scm_hook_executed') {
        set({ pendingHookPlan: null, lastHookOutcome: res.outcome })
        if (res.outcome.kind === 'executed_approved' || res.outcome.kind === 'executed_with_hooks_disabled') {
          get().pushToast({ tone: 'ok', text: i18n.t('git.hookExecutedToast') })
        } else {
          get().pushToast({ tone: 'err', text: i18n.t('git.hookRejectedToast') })
        }
        return res.outcome
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  clearPendingHookPlan: () => set({ pendingHookPlan: null }),

  requestWorkspacePopoverOpen: () =>
    set((s) => ({ activeView: 'chat', workspacePopoverRequestSeq: s.workspacePopoverRequestSeq + 1 })),

  refreshMcpServers: async (workspaceScopeId = null) => {
    try {
      const res = await get().client.query({ op: 'list_mcp_servers', workspace_scope_id: workspaceScopeId })
      if (res.op === 'mcp_server_list') {
        set({ mcpServers: res.servers })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  controlMcpServer: async (serverId, action) => {
    set({ mcpControllingId: serverId })
    try {
      const res = await get().client.command({
        op: 'control_mcp_server',
        server_id: serverId,
        action,
      })
      if (res.op === 'mcp_server_updated') {
        set((s) => ({
          mcpControllingId: null,
          mcpServers: s.mcpServers.map((srv) => (srv.server_id === serverId ? res.server : srv)),
        }))
        get().pushToast({ tone: 'ok', text: i18n.t('mcp.actionDoneToast', { name: res.server.name }) })
        return res.server
      }
      set({ mcpControllingId: null })
      return null
    } catch (err) {
      set({ mcpControllingId: null })
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  refreshSkills: async (workspaceScopeId = null, botId = null) => {
    try {
      const res = await get().client.query({
        op: 'list_skills',
        workspace_scope_id: workspaceScopeId,
        bot_id: botId,
      })
      if (res.op === 'skill_catalog') {
        set({ skillManifests: res.manifests, skillBindings: res.bindings })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  bindBotSkill: async (botId, skillName, contentDigest, workspaceScopeId = null) => {
    const key = `${botId}:${skillName}`
    set({ skillUpdatingKey: key })
    try {
      const res = await get().client.command({
        op: 'bind_bot_skill',
        bot_id: botId,
        workspace_scope_id: workspaceScopeId,
        skill_name: skillName,
        content_digest: contentDigest,
        credential_ref: null,
      })
      if (res.op === 'bot_skill_binding_updated') {
        set((s) => {
          const rest = s.skillBindings.filter(
            (b) => !(b.target.kind === 'bot' && b.target.bot_id === botId && b.skill_name === skillName),
          )
          return { skillUpdatingKey: null, skillBindings: [...rest, res.binding] }
        })
        get().pushToast({ tone: 'ok', text: i18n.t('skills.boundToast', { name: skillName }) })
        return true
      }
      set({ skillUpdatingKey: null })
      return false
    } catch (err) {
      set({ skillUpdatingKey: null })
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  unbindBotSkill: async (botId, skillName, workspaceScopeId = null) => {
    const key = `${botId}:${skillName}`
    set({ skillUpdatingKey: key })
    try {
      const res = await get().client.command({
        op: 'unbind_bot_skill',
        bot_id: botId,
        workspace_scope_id: workspaceScopeId,
        skill_name: skillName,
      })
      if (res.op === 'bot_skill_binding_updated') {
        set((s) => {
          const rest = s.skillBindings.filter(
            (b) => !(b.target.kind === 'bot' && b.target.bot_id === botId && b.skill_name === skillName),
          )
          return { skillUpdatingKey: null, skillBindings: [...rest, res.binding] }
        })
        get().pushToast({ tone: 'ok', text: i18n.t('skills.unboundToast', { name: skillName }) })
        return true
      }
      set({ skillUpdatingKey: null })
      return false
    } catch (err) {
      set({ skillUpdatingKey: null })
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  setPtyDrawerOpen: (ptyDrawerOpen) => set({ ptyDrawerOpen }),
  togglePtyDrawer: () => set((s) => ({ ptyDrawerOpen: !s.ptyDrawerOpen })),

  startPtySession: async (dimensions = { cols: 100, rows: 24 }, initialLabel = null) => {
    const state = get()
    const activeSnap = state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined
    const wsId =
      activeSnap && activeSnap.summary.workspace.kind !== 'unbound'
        ? activeSnap.summary.workspace.scope_id
        : null
    if (subRegistry.ptySub) {
      const prev = subRegistry.ptySub
      subRegistry.ptySub = null
      subRegistry.ptySubSessionId = null
      await prev.unsubscribe().catch(() => {})
    }
    try {
      const res = await state.client.command({
        op: 'start_pty_session',
        session_id: state.activeSessionId,
        workspace_scope_id: wsId,
        dimensions,
        initial_label: initialLabel,
      })
      if (res.op === 'pty_session_started') {
        const pty = res.pty
        set({
          ptyDrawerOpen: true,
          ptySession: pty,
          ptyChunks: [],
          ptyOscEvents: [],
          ptyBackpressure: null,
          ptyExited: null,
        })
        const sub = await state.client.subscribe(
          { kind: 'pty_output', pty_session_id: pty.pty_session_id },
          {
            onEvent: (payload) => {
              if (payload.channel !== 'pty_output') return
              const ev = payload.event
              if (ev.kind === 'output_chunk') {
                if (ev.pty_session_id !== get().ptySession?.pty_session_id) return
                set((s) => ({
                  ptyChunks: [...s.ptyChunks.slice(-200), ev.data],
                  ptyBackpressure: ev.backpressure ?? s.ptyBackpressure,
                }))
              } else if (ev.kind === 'osc7501') {
                if (ev.event.pty_session_id !== get().ptySession?.pty_session_id) return
                set((s) => ({
                  ptyOscEvents: [...s.ptyOscEvents.slice(-50), ev.event],
                  ptyBackpressure: ev.event.truncated
                    ? (s.ptyBackpressure ?? { dropped_bytes: 0, truncated: true, coalesced_chunks: 1 })
                    : s.ptyBackpressure,
                }))
              } else if (ev.kind === 'exited') {
                if (ev.pty_session_id !== get().ptySession?.pty_session_id) return
                // W2-QA-FIX-UI (B4b/B4c): exit_code == null represents active termination / signal abort
                // and MUST NEVER be coerced to 0; clear stale OSC completion events on termination.
                const hasNumericExit = ev.exit_code != null
                set((s) => ({
                  ptySession: s.ptySession
                    ? { ...s.ptySession, state: hasNumericExit ? 'exited' : 'terminated' }
                    : null,
                  ptyExited: { exit_code: ev.exit_code ?? null, cleanup: ev.cleanup },
                  ptyOscEvents: hasNumericExit ? s.ptyOscEvents : [],
                }))
              }
            },
          },
          { sinceSeq: null },
        )
        subRegistry.ptySub = sub
        subRegistry.ptySubSessionId = pty.pty_session_id
        return pty
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  writePtyInput: async (data, lane = 'standard') => {
    const pty = get().ptySession
    if (!pty) return false
    // W2-R2-FIX-UI (#4): immediately clear stale command completion badge when submitting a new command.
    if (pty.state === 'running' && /\r|\n/.test(data)) {
      set({ ptyOscEvents: [] })
    }
    try {
      const res = await get().client.command({
        op: 'write_pty_input',
        pty_session_id: pty.pty_session_id,
        data,
        lane,
      })
      return res.op === 'pty_input_accepted'
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  resizePtySession: async (dimensions) => {
    const pty = get().ptySession
    if (!pty) return false
    try {
      const res = await get().client.command({
        op: 'resize_pty_session',
        pty_session_id: pty.pty_session_id,
        dimensions,
      })
      if (res.op === 'pty_session_resized') {
        set((s) => ({
          ptySession: s.ptySession ? { ...s.ptySession, dimensions: res.dimensions } : null,
        }))
        return true
      }
      return false
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  terminatePtySession: async (force = false) => {
    const pty = get().ptySession
    if (!pty) return false
    try {
      const res = await get().client.command({
        op: 'terminate_pty_session',
        pty_session_id: pty.pty_session_id,
        force,
      })
      if (subRegistry.ptySub) {
        const prev = subRegistry.ptySub
        subRegistry.ptySub = null
        subRegistry.ptySubSessionId = null
        await prev.unsubscribe().catch(() => {})
      }
      if (res.op === 'pty_session_terminated') {
        // W2-QA-FIX-UI (B4c): voluntary termination has NO numeric exit code (never fabricate exit 0)
        // and clears historical OSC completion badges so "Terminated" never coexists with "exit 0".
        set((s) => ({
          ptySession: s.ptySession ? { ...s.ptySession, state: 'terminated' } : null,
          ptyExited: { exit_code: null, cleanup: res.cleanup },
          ptyOscEvents: [],
        }))
        return true
      }
      return false
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  refreshUpgradeStatus: async () => {
    try {
      const res = await get().client.query({ op: 'get_upgrade_status' })
      if (res.op === 'upgrade_status') {
        set({ upgradeStatus: res.status })
        return res.status
      }
      return null
    } catch {
      return null
    }
  },

  refreshRecoveryCheckpoints: async (includeTerminal = false) => {
    try {
      const res = await get().client.query({
        op: 'list_recovery_checkpoints',
        include_terminal: includeTerminal,
      })
      if (res.op === 'recovery_checkpoint_list') {
        set({ recoveryQueue: res.queue })
        return res.queue
      }
      return null
    } catch {
      return null
    }
  },

  resolveRecoveryCheckpoint: async (commandId, actionId, decision) => {
    const key = `${commandId}:${actionId}`
    set({ resolvingCheckpointKey: key })
    try {
      const state = get()
      // Wave 3 Tauri boundary: NEVER dispatch deprecated resolve_recovery_checkpoint in Tauri mode;
      // route strictly through daemon-issued authoritative NeedsYouEntry -> hex_native_command.
      if (state.client.mode === 'tauri') {
        const entry = state.needsYouEntries.find(
          (e) =>
            e.detail.kind === 'recovery_checkpoint' &&
            e.detail.entry.command_id === commandId &&
            e.detail.entry.action_id === actionId,
        )
        if (!entry) {
          set({ resolvingCheckpointKey: null })
          get().pushToast({ tone: 'err', text: i18n.t('needsYou.missingAuthoritativeEntry') })
          return false
        }
        const status = await state.resolveNeedsYou(
          entry,
          { kind: 'confirm_recovery', decision, new_command_id: null },
          null,
        )
        set({ resolvingCheckpointKey: null })
        if (status === 'resolved') {
          await get().refreshRecoveryCheckpoints(false)
          return true
        }
        return false
      }
      const res = await state.client.command({
        op: 'resolve_recovery_checkpoint',
        command_id: commandId,
        action_id: actionId,
        decision,
        new_command_id: decision === 'confirm_resume' ? `resume-${Date.now()}` : null,
      })
      if (res.op === 'recovery_checkpoint_resolved') {
        await get().refreshRecoveryCheckpoints(false)
        set({ resolvingCheckpointKey: null })
        get().pushToast({
          tone: 'ok',
          text:
            decision === 'confirm_resume'
              ? i18n.t('recovery.resumedToast')
              : i18n.t('recovery.abandonedToast'),
        })
        return true
      }
      set({ resolvingCheckpointKey: null })
      return false
    } catch (err) {
      set({ resolvingCheckpointKey: null })
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  setSessionSearch: (sessionSearch) => set({ sessionSearch }),

  setIncludeArchivedSessions: async (include) => {
    set({ includeArchivedSessions: include })
    try {
      const res = await get().client.query({
        op: 'list_sessions',
        search: null,
        limit: 100,
        include_archived: include,
      })
      if (res.op === 'session_list') {
        set({ sessions: res.sessions })
      }
    } catch (err) {
      pushErrorToast(normalizeProtocolError(err))
    }
  },

  refreshSessionSnapshot: async (sessionId) => {
    const existing = inFlightSnapshotRefreshes.get(sessionId)
    if (existing) return existing
    const client = get().client
    let jobRef: Promise<CanonicalSessionSnapshot | null> | null = null
    const job = (async (): Promise<CanonicalSessionSnapshot | null> => {
      try {
        const res = await client.query({ op: 'load_session', session_id: sessionId, since_seq: null, limit: null })
        if (get().client !== client) return null
        if (res.op === 'session_loaded') {
          set((s) => ({
            snapshots: { ...s.snapshots, [sessionId]: res.snapshot },
            sessions: s.sessions.map((x) => (x.session_id === sessionId ? res.snapshot.summary : x)),
            permissionModeBySession: res.snapshot.summary.permission_mode
              ? { ...s.permissionModeBySession, [sessionId]: res.snapshot.summary.permission_mode }
              : s.permissionModeBySession,
          }))
          return res.snapshot
        }
        return null
      } catch {
        return null
      } finally {
        if (jobRef && inFlightSnapshotRefreshes.get(sessionId) === jobRef) {
          inFlightSnapshotRefreshes.delete(sessionId)
        }
      }
    })()
    jobRef = job
    inFlightSnapshotRefreshes.set(sessionId, job)
    return job
  },

  selectSession: async (sessionId) => {
    const token = ++sessionLoadToken
    set({ activeSessionId: sessionId })
    if (get().activeView === 'chat') {
      void get().syncNotificationContext(sessionId)
    }
    const { client } = get()

    // Unsubscribe previous session timeline before binding new one.
    if (subRegistry.sessionSub) {
      const prev = subRegistry.sessionSub
      subRegistry.sessionSub = null
      await prev.unsubscribe().catch(() => {})
    }

    try {
      const res = await client.query({ op: 'load_session', session_id: sessionId, since_seq: null, limit: null })
      // Race isolation: drop stale load_session result if user already switched away.
      if (token !== sessionLoadToken || get().activeSessionId !== sessionId) return

      if (res.op === 'session_loaded') {
        const snap = res.snapshot
        set((s) => {
          const fromGlobal = s.cuaGlobalSnapshot
            ? (s.cuaGlobalSnapshot.active_runs.find((r) => r.session_id === sessionId) ??
                s.cuaGlobalSnapshot.active_runs[0] ??
                null)
            : s.cuaSnapshot
          return {
            snapshots: { ...s.snapshots, [sessionId]: snap },
            cuaSnapshot: snap.active_cua ?? fromGlobal,
            permissionModeBySession: snap.summary.permission_mode
              ? { ...s.permissionModeBySession, [sessionId]: snap.summary.permission_mode }
              : s.permissionModeBySession,
          }
        })

        // SessionTimeline stream seq is independent from CanonicalSessionSnapshot.head_seq ledger space.
        // Always subscribe with fresh monotonic subscriptionId and sinceSeq: null.
        const handle = await client.subscribe(
          { kind: 'session_timeline', session_id: sessionId },
          {
            onEvent: (payload) => {
              if (payload.channel === 'session_delta') {
                get().applyStreamDelta(payload.delta)
              }
            },
            onError: (error) => {
              set((s) => ({
                sessionErrors: { ...s.sessionErrors, [sessionId]: { session_id: sessionId, error } },
              }))
            },
          },
          { sinceSeq: null },
        )
        if (token !== sessionLoadToken) {
          await handle.unsubscribe().catch(() => {})
          return
        }
        subRegistry.sessionSub = handle
      }
    } catch (err) {
      if (token !== sessionLoadToken) return
      set((s) => ({
        sessionErrors: {
          ...s.sessionErrors,
          [sessionId]: { session_id: sessionId, error: normalizeProtocolError(err) },
        },
      }))
    }
  },

  createNewSession: async (target, workspace = { kind: 'unbound' }, title, opts) => {
    const { client, bots, sessions, snapshots, boundWorkspaces, boundWorkspacesLoaded } = get()
    // Fail-closed trust boundary (W1W-DESKTOP msg_4207bc333f54 / W1W-SCOPE):
    // In real Tauri mode, never dispatch a frontend-derived WorkspaceScope not previously returned by daemon.
    const trusted = boundWorkspacesLoaded
      ? isTrustedDaemonWorkspace(workspace, [], {}, boundWorkspaces)
      : isTrustedDaemonWorkspace(workspace, sessions, snapshots, boundWorkspaces)
    if (client.mode === 'tauri' && !trusted) {
      get().pushToast({ tone: 'err', text: i18n.t('chat.workspaceTauriUnsupported') })
      return null
    }
    const resolvedTarget: SessionTarget = target ?? {
      kind: 'direct_bot',
      bot_id: bots[0]?.bot_id ?? 'bot-architect',
    }
    try {
      const res = await client.command({
        op: 'create_session',
        target: resolvedTarget,
        workspace,
        title: title ?? null,
        ...(opts?.isInstant ? { is_instant: true } : {}),
      })
      if (res.op === 'session_created') {
        const session = res.session
        set((s) => ({
          sessions: [session, ...s.sessions.filter((x) => x.session_id !== session.session_id)],
          activeView: 'chat',
          composerFocusSeq: s.composerFocusSeq + 1,
        }))
        await get().selectSession(session.session_id)
        return session
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  updateSessionMeta: async (sessionId, patch) => {
    try {
      const res = await get().client.command({
        op: 'update_session_meta',
        session_id: sessionId,
        title: patch.title ?? null,
        pinned: patch.pinned ?? null,
        archived: patch.archived ?? null,
      })
      if (res.op === 'session_meta_updated') {
        const updated = res.summary
        set((s) => {
          const nextSessions =
            updated.archived && !s.includeArchivedSessions
              ? s.sessions.filter((x) => x.session_id !== sessionId)
              : s.sessions.map((x) => (x.session_id === sessionId ? updated : x))
          const prevSnap = s.snapshots[sessionId]
          return {
            sessions: nextSessions,
            snapshots: prevSnap
              ? { ...s.snapshots, [sessionId]: { ...prevSnap, summary: updated } }
              : s.snapshots,
            pinnedSessionIds: updated.pinned
              ? s.pinnedSessionIds.includes(sessionId)
                ? s.pinnedSessionIds
                : [sessionId, ...s.pinnedSessionIds]
              : s.pinnedSessionIds.filter((id) => id !== sessionId),
          }
        })
        return updated
      }
      return null
    } catch (err) {
      pushErrorToast(normalizeProtocolError(err))
      return null
    }
  },

  setSessionPermissionMode: async (sessionId, mode) => {
    const state = get()
    const client = state.client
    const currentMode: SessionPermissionMode =
      state.snapshots[sessionId]?.summary.permission_mode ??
      state.sessions.find((x) => x.session_id === sessionId)?.permission_mode ??
      state.permissionModeBySession[sessionId] ??
      'controlled_approval'
    const needsNative = shouldRoutePermissionModeNative(currentMode, mode)
    const req = {
      op: 'set_session_permission_mode' as const,
      session_id: sessionId,
      mode,
      host_approval_receipt_id: null,
    }
    try {
      // Strict single-channel fail-closed dispatch: NEVER fall back to client.command when native routing is required; update state ONLY from authoritative ack.
      let res
      if (needsNative) {
        if (!client.nativeCommand) {
          throw new ProtocolErrorException({
            code: 'unauthorized',
            message: 'Native command channel unavailable',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        res = await client.nativeCommand(req)
      } else {
        res = await client.command(req)
      }
      if (res.op === 'session_permission_mode_updated') {
        const applied = res.mode
        set((s) => {
          const prevSnap = s.snapshots[sessionId]
          return {
            permissionModeBySession: { ...s.permissionModeBySession, [sessionId]: applied },
            sessions: s.sessions.map((x) => (x.session_id === sessionId ? { ...x, permission_mode: applied } : x)),
            snapshots: prevSnap
              ? {
                  ...s.snapshots,
                  [sessionId]: { ...prevSnap, summary: { ...prevSnap.summary, permission_mode: applied } },
                }
              : s.snapshots,
          }
        })
        return true
      }
      return false
    } catch (err) {
      const pe = normalizeProtocolError(err)
      if (pe.code !== 'user_cancelled') {
        pushErrorToast(pe)
      }
      return false
    }
  },

  switchEmptySessionTarget: async (sessionId, target, title) => {
    const state = get()
    const snap = state.snapshots[sessionId]
    const live = state.liveTurns[sessionId]
    // Only empty idle sessions switch in place; non-empty sessions create a new session cleanly.
    if ((snap && snap.entries.length > 0) || live) {
      return state.createNewSession(target, snap?.summary.workspace ?? { kind: 'unbound' }, title)
    }
    const curTarget = snap?.summary.target ?? state.sessions.find((s) => s.session_id === sessionId)?.target
    if (
      curTarget &&
      curTarget.kind === target.kind &&
      ((curTarget.kind === 'direct_bot' && target.kind === 'direct_bot' && curTarget.bot_id === target.bot_id) ||
        (curTarget.kind === 'group_chat' && target.kind === 'group_chat' && curTarget.group_id === target.group_id))
    ) {
      return snap?.summary ?? state.sessions.find((s) => s.session_id === sessionId) ?? null
    }
    const workspace = snap?.summary.workspace ?? { kind: 'unbound' as const }
    const prevDraft = state.draftsBySession[sessionId] ?? ''
    const prevPastedSnippets = state.pastedSnippetsBySession[sessionId] ?? []
    const prevAttachments = state.attachmentsBySession[sessionId] ?? []
    const trusted = state.boundWorkspacesLoaded
      ? isTrustedDaemonWorkspace(workspace, [], {}, state.boundWorkspaces)
      : isTrustedDaemonWorkspace(workspace, state.sessions, state.snapshots, state.boundWorkspaces)
    if (state.client.mode === 'tauri' && !trusted) {
      get().pushToast({ tone: 'err', text: i18n.t('chat.workspaceTauriUnsupported') })
      return null
    }
    try {
      const res = await state.client.command({
        op: 'create_session',
        target,
        workspace,
        title: title ?? null,
      })
      if (res.op === 'session_created') {
        const nextSession = res.session
        const optimisticSnap: CanonicalSessionSnapshot = {
          summary: nextSession,
          from_seq: 0,
          head_seq: 0,
          truncated: false,
          entries: [],
          active_turns: [],
          active_cua: null,
        }
        set((s) => {
          const nextDrafts = { ...s.draftsBySession }
          const nextPastedSnippets = { ...s.pastedSnippetsBySession }
          const nextAttachments = { ...s.attachmentsBySession }
          delete nextDrafts[sessionId]
          delete nextPastedSnippets[sessionId]
          delete nextAttachments[sessionId]
          nextDrafts[nextSession.session_id] = prevDraft
          nextPastedSnippets[nextSession.session_id] = prevPastedSnippets
          nextAttachments[nextSession.session_id] = prevAttachments
          writePersistedDraft(sessionId, '')
          if (prevDraft) {
            writePersistedDraft(nextSession.session_id, prevDraft)
          }
          const nextSnapshots = { ...s.snapshots, [nextSession.session_id]: optimisticSnap }
          // Replace the empty placeholder session in place so the sidebar stays clean.
          const replaced = s.sessions.some((x) => x.session_id === sessionId)
            ? s.sessions.map((x) => (x.session_id === sessionId ? nextSession : x))
            : [nextSession, ...s.sessions]
          return {
            sessions: replaced,
            snapshots: nextSnapshots,
            draftsBySession: nextDrafts,
            pastedSnippetsBySession: nextPastedSnippets,
            attachmentsBySession: nextAttachments,
            activeSessionId: nextSession.session_id,
            activeView: 'chat',
            composerFocusSeq: s.composerFocusSeq + 1,
          }
        })
        await get().selectSession(nextSession.session_id)
        return nextSession
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  setSessionDraft: (sessionId, text) => {
    writePersistedDraft(sessionId, text)
    set((s) => ({
      draftsBySession: { ...s.draftsBySession, [sessionId]: text },
    }))
  },

  addPastedSnippet: (sessionId, snippet) =>
    set((s) => ({
      pastedSnippetsBySession: {
        ...s.pastedSnippetsBySession,
        [sessionId]: [...(s.pastedSnippetsBySession[sessionId] ?? []), snippet],
      },
    })),

  removePastedSnippet: (sessionId, snippetId) =>
    set((s) => ({
      pastedSnippetsBySession: {
        ...s.pastedSnippetsBySession,
        [sessionId]: (s.pastedSnippetsBySession[sessionId] ?? []).filter((item) => item.id !== snippetId),
      },
    })),

  clearPastedSnippets: (sessionId) =>
    set((s) => ({
      pastedSnippetsBySession: { ...s.pastedSnippetsBySession, [sessionId]: [] },
    })),

  insertComposerText: (snippet) => {
    const sid = get().activeSessionId
    if (!sid) return
    set((s) => {
      const prev = s.draftsBySession[sid] ?? ''
      const joined = prev.trim().length > 0 ? `${prev.trimEnd()}\n${snippet}` : snippet
      return { draftsBySession: { ...s.draftsBySession, [sid]: joined } }
    })
  },

  attachElementAnnotation: (annotation) => {
    const sid = get().activeSessionId
    if (!sid) return
    // Security invariant: attaches pure data card to composer ONLY, NEVER auto-sends.
    set((s) => ({
      attachmentsBySession: {
        ...s.attachmentsBySession,
        [sid]: [...(s.attachmentsBySession[sid] ?? []), { kind: 'element_annotation', annotation }],
      },
    }))
  },

  addAttachment: (sessionId, attachment) =>
    set((s) => ({
      attachmentsBySession: {
        ...s.attachmentsBySession,
        [sessionId]: [...(s.attachmentsBySession[sessionId] ?? []), attachment],
      },
    })),

  removeAttachment: (sessionId, index) =>
    set((s) => ({
      attachmentsBySession: {
        ...s.attachmentsBySession,
        [sessionId]: (s.attachmentsBySession[sessionId] ?? []).filter((_, i) => i !== index),
      },
    })),

  setSessionBackendOverride: (sessionId, override) =>
    set((s) => ({
      overrideBackendBySession: { ...s.overrideBackendBySession, [sessionId]: override },
    })),

  refreshBoundWorkspaces: async () => {
    const { client } = get()
    try {
      const res = await client.query({ op: 'list_bound_workspaces' })
      if (res.op === 'bound_workspaces') {
        set({ boundWorkspaces: dedupeBoundWorkspaces(res.workspaces), boundWorkspacesLoaded: true })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  applyHostBoundWorkspace: async (scope) => {
    if (scope.kind === 'unbound') return
    set((s) => ({
      boundWorkspaces: dedupeBoundWorkspaces([scope, ...s.boundWorkspaces]),
      boundWorkspacesLoaded: true,
    }))
    const activeSessionId = get().activeSessionId
    if (activeSessionId) {
      await get().bindWorkspace(activeSessionId, scope)
    }
    const { client } = get()
    const [boundWsRes, debugRes] = await Promise.all([
      client.query({ op: 'list_bound_workspaces' }).catch(() => null),
      client.query({ op: 'debug_log_status' }).catch(() => null),
    ])
    set((s) => ({
      boundWorkspaces:
        boundWsRes && boundWsRes.op === 'bound_workspaces'
          ? dedupeBoundWorkspaces([scope, ...boundWsRes.workspaces])
          : s.boundWorkspaces,
      debugLogStatus: debugRes && debugRes.op === 'debug_log_status' ? debugRes.status : s.debugLogStatus,
    }))
  },

  pickAndBindWorkspace: async (sessionId = null) => {
    const { client } = get()
    set({ pickingWorkspace: true })
    try {
      const result = await client.pickAndBindWorkspace()
      if (result.status === 'cancelled') {
        // User dismissed the native folder picker -> silent no-op, NEVER flash red error or error toast!
        set({ pickingWorkspace: false })
        return result
      }
      const { scope } = result
      if (scope.kind !== 'unbound') {
        set((s) => ({
          boundWorkspaces: dedupeBoundWorkspaces([scope, ...s.boundWorkspaces]),
          boundWorkspacesLoaded: true,
        }))
        const targetSessionId = sessionId ?? get().activeSessionId
        if (targetSessionId) {
          await get().bindWorkspace(targetSessionId, scope)
        }
        const [boundWsRes, debugRes] = await Promise.all([
          client.query({ op: 'list_bound_workspaces' }).catch(() => null),
          client.query({ op: 'debug_log_status' }).catch(() => null),
        ])
        set((s) => ({
          boundWorkspaces:
            boundWsRes && boundWsRes.op === 'bound_workspaces'
              ? dedupeBoundWorkspaces([scope, ...boundWsRes.workspaces])
              : s.boundWorkspaces,
          debugLogStatus: debugRes && debugRes.op === 'debug_log_status' ? debugRes.status : s.debugLogStatus,
        }))
      }
      set({ pickingWorkspace: false })
      return result
    } catch (err) {
      set({ pickingWorkspace: false })
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  unbindWorkspace: async (workspaceScopeId) => {
    const { client } = get()
    set({ unbindingWorkspaceId: workspaceScopeId })
    try {
      const res = await client.command({
        op: 'unbind_workspace',
        workspace_scope_id: workspaceScopeId,
      })
      if (res.op !== 'workspace_unbound') {
        set({ unbindingWorkspaceId: null })
        return false
      }

      const activeSessionId = get().activeSessionId
      const affectedSnapshotIds = Object.values(get().snapshots)
        .filter(
          (snap) =>
            snap.summary.workspace.kind !== 'unbound' &&
            snap.summary.workspace.scope_id === workspaceScopeId,
        )
        .map((snap) => snap.summary.session_id)
      const reloadIds = new Set<SessionId>(affectedSnapshotIds)
      if (activeSessionId) reloadIds.add(activeSessionId)

      const [boundWsRes, sessRes, debugRes, ...reloadedSnaps] = await Promise.all([
        client.query({ op: 'list_bound_workspaces' }).catch(() => null),
        client.query({ op: 'list_sessions', search: null, limit: 100 }).catch(() => null),
        client.query({ op: 'debug_log_status' }).catch(() => null),
        ...[...reloadIds].map((sid) =>
          client
            .query({ op: 'load_session', session_id: sid, since_seq: null, limit: null })
            .catch(() => null),
        ),
      ])

      set((s) => {
        const nextBound =
          boundWsRes && boundWsRes.op === 'bound_workspaces'
            ? dedupeBoundWorkspaces(boundWsRes.workspaces).filter((w) => w.scope_id !== workspaceScopeId)
            : s.boundWorkspaces.filter((w) => w.scope_id !== workspaceScopeId)

        const nextSessions =
          sessRes && sessRes.op === 'session_list'
            ? sessRes.sessions
            : s.sessions.map((sess) =>
                sess.workspace.kind !== 'unbound' && sess.workspace.scope_id === workspaceScopeId
                  ? { ...sess, workspace: { kind: 'unbound' } as WorkspaceScope }
                  : sess,
              )

        const nextSnapshots = { ...s.snapshots }
        for (const r of reloadedSnaps) {
          if (r && r.op === 'session_loaded') {
            nextSnapshots[r.snapshot.summary.session_id] = r.snapshot
          }
        }
        // Ensure any cached snapshot still referencing the unbound workspace is updated consistently.
        for (const [sid, snap] of Object.entries(nextSnapshots)) {
          if (snap.summary.workspace.kind !== 'unbound' && snap.summary.workspace.scope_id === workspaceScopeId) {
            nextSnapshots[sid] = {
              ...snap,
              summary: { ...snap.summary, workspace: { kind: 'unbound' } },
            }
          }
        }

        return {
          unbindingWorkspaceId: null,
          boundWorkspaces: nextBound,
          boundWorkspacesLoaded: true,
          sessions: nextSessions,
          snapshots: nextSnapshots,
          debugLogStatus: debugRes && debugRes.op === 'debug_log_status' ? debugRes.status : s.debugLogStatus,
        }
      })
      return true
    } catch (err) {
      // Honest failure: keep boundWorkspaces, sessions, snapshots & debugLogStatus untouched.
      set({ unbindingWorkspaceId: null })
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  bindWorkspace: async (sessionId, workspace) => {
    const { client, sessions, snapshots, boundWorkspaces, boundWorkspacesLoaded } = get()
    // Fail-closed trust boundary (W1W-DESKTOP msg_4207bc333f54 / W1W-SCOPE):
    // In real Tauri mode, only daemon-returned WorkspaceScopes (or unbound) may be bound.
    const trusted = boundWorkspacesLoaded
      ? isTrustedDaemonWorkspace(workspace, [], {}, boundWorkspaces)
      : isTrustedDaemonWorkspace(workspace, sessions, snapshots, boundWorkspaces)
    if (client.mode === 'tauri' && !trusted) {
      get().pushToast({ tone: 'err', text: i18n.t('chat.workspaceTauriUnsupported') })
      return
    }
    const current = snapshots[sessionId]?.summary.workspace
    const op = current && current.kind !== 'unbound' ? 'switch_workspace' : 'bind_workspace'
    try {
      const res = await client.command({ op, session_id: sessionId, workspace })
      if (res.op === 'workspace_updated') {
        const loadRes = await client.query({ op: 'load_session', session_id: sessionId, since_seq: null, limit: null })
        if (loadRes.op === 'session_loaded') {
          const nextScopeId = workspace.kind !== 'unbound' ? workspace.scope_id : null
          set((s) => ({
            boundWorkspaces:
              workspace.kind !== 'unbound'
                ? dedupeBoundWorkspaces([workspace, ...s.boundWorkspaces])
                : s.boundWorkspaces,
            snapshots: { ...s.snapshots, [sessionId]: loadRes.snapshot },
            sessions: s.sessions.map((x) => (x.session_id === sessionId ? loadRes.snapshot.summary : x)),
            worktreeReclaimNotice:
              s.worktreeReclaimNotice && s.worktreeReclaimNotice.workspaceScopeId === nextScopeId
                ? s.worktreeReclaimNotice
                : null,
          }))
        }
        // W2-QA-FIX-UI (B2): always refresh worktree list after binding/switching to a git_repo
        // so branch switch / hook / reclaim actions never reference stale worktree_ids.
        if (workspace.kind === 'git_repo') {
          await get().refreshWorktrees(workspace.scope_id)
        }
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  detachWorkspace: async (sessionId) => {
    const { client } = get()
    try {
      const res = await client.command({ op: 'detach_workspace', session_id: sessionId })
      if (res.op === 'workspace_updated') {
        const loadRes = await client.query({ op: 'load_session', session_id: sessionId, since_seq: null, limit: null })
        if (loadRes.op === 'session_loaded') {
          set((s) => ({
            snapshots: { ...s.snapshots, [sessionId]: loadRes.snapshot },
            sessions: s.sessions.map((x) => (x.session_id === sessionId ? loadRes.snapshot.summary : x)),
          }))
        }
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  sendMessage: async (sessionId, explicitText, mentions = []) => {
    const state = get()
    const rawDraft = state.draftsBySession[sessionId] ?? ''
    const snippets = state.pastedSnippetsBySession[sessionId] ?? []
    const useComposerState = explicitText === undefined
    const text = useComposerState
      ? snippets.length > 0
        ? composeOutgoingMessage(rawDraft, snippets)
        : rawDraft.trim()
      : explicitText.trim()
    const attachments = state.attachmentsBySession[sessionId] ?? []
    const richAttachments = state.richAttachmentsBySession[sessionId] ?? []
    const replyTo = state.replyToBySession[sessionId] ?? null
    const attachmentTokens = richAttachments
      .map((att) => att.attachmentToken)
      .filter((tok): tok is string => Boolean(tok))
    // Desktop-staged attachments travel strictly via `attachment_tokens` (never duplicated in inline `attachments`).
    const convertedRichAttachments: MessageAttachment[] = richAttachments
      .filter((att) => !att.attachmentToken)
      .map((att) => ({
        kind: 'file_ref',
        display_path: att.virtualPath ?? att.fileName ?? att.label,
        mime_type: att.mimeType ?? null,
        byte_len: att.sizeBytes ?? 0,
      }))
    const allAttachments = filterOutboundInlineAttachments([...attachments, ...convertedRichAttachments])
    if (!text.trim() && allAttachments.length === 0 && attachmentTokens.length === 0) return

    const snap = state.snapshots[sessionId]
    const isGroupSession = snap?.summary.target.kind === 'group_chat'
    const uiReplyTarget = state.groupReplyTargetBySession[sessionId]
    const wireReplyTarget: ReplyTarget | null = isGroupSession
      ? uiReplyTarget?.mode === 'all'
        ? { kind: 'all' }
        : uiReplyTarget?.mode === 'bot'
          ? { kind: 'single_bot', bot_id: uiReplyTarget.botId }
          : { kind: 'smart' }
      : null

    const override = state.overrideBackendBySession[sessionId]
    // Clear draft, pasted snippets, reply reference & attachments optimistically for this session only.
    writePersistedDraft(sessionId, '')
    set((s) => ({
      draftsBySession: { ...s.draftsBySession, [sessionId]: '' },
      pastedSnippetsBySession: useComposerState
        ? { ...s.pastedSnippetsBySession, [sessionId]: [] }
        : s.pastedSnippetsBySession,
      attachmentsBySession: { ...s.attachmentsBySession, [sessionId]: [] },
      richAttachmentsBySession: { ...s.richAttachmentsBySession, [sessionId]: [] },
      replyToBySession: { ...s.replyToBySession, [sessionId]: null },
      sessionErrors: { ...s.sessionErrors, [sessionId]: null },
    }))

    try {
      const res = await state.client.command({
        op: 'send_message',
        session_id: sessionId,
        text,
        attachments: allAttachments,
        mentions,
        override_backend_id: override?.backend_id ?? null,
        override_model_id: override?.model_id ?? null,
        ...(replyTo ? { reply_to: replyTo } : {}),
        ...(attachmentTokens.length > 0 ? { attachment_tokens: attachmentTokens } : {}),
        ...(wireReplyTarget ? { reply_target: wireReplyTarget } : {}),
      })
      if (res.op === 'message_accepted') {
        if (text.trim()) {
          get().recordSentPrompt(sessionId, text)
        }
        // B4b: revoke composer ObjectURLs ONLY after daemon accepts the message so failed sends preserve previews on rollback.
        revokeAttachmentObjectUrls(richAttachments)
        // W1W-RECHECK Defect 2: immediately clear consumed one-shot engine override so it
        // NEVER leaks into the next turn's routing.
        if (override) {
          set((s) => {
            const cur = s.overrideBackendBySession[sessionId]
            if (cur && cur.backend_id === override.backend_id && cur.model_id === override.model_id) {
              return {
                overrideBackendBySession: { ...s.overrideBackendBySession, [sessionId]: null },
              }
            }
            return s
          })
        }
        const loadRes = await state.client.query({
          op: 'load_session',
          session_id: sessionId,
          since_seq: null,
          limit: null,
        })
        if (loadRes.op === 'session_loaded') {
          set((s) => ({
            snapshots: { ...s.snapshots, [sessionId]: loadRes.snapshot },
            sessions: s.sessions.map((x) => (x.session_id === sessionId ? loadRes.snapshot.summary : x)),
          }))
        }
      }
    } catch (err) {
      // Restore draft & pasted snippets on send failure (and re-persist to localStorage) so user never loses text.
      const error = normalizeProtocolError(err)
      const restoredDraft = useComposerState ? rawDraft : text
      writePersistedDraft(sessionId, restoredDraft)
      set((s) => ({
        draftsBySession: { ...s.draftsBySession, [sessionId]: restoredDraft },
        pastedSnippetsBySession: useComposerState
          ? { ...s.pastedSnippetsBySession, [sessionId]: snippets }
          : s.pastedSnippetsBySession,
        attachmentsBySession: { ...s.attachmentsBySession, [sessionId]: attachments },
        richAttachmentsBySession: { ...s.richAttachmentsBySession, [sessionId]: richAttachments },
        replyToBySession: { ...s.replyToBySession, [sessionId]: replyTo },
        sessionErrors: { ...s.sessionErrors, [sessionId]: { session_id: sessionId, error } },
      }))
    }
  },

  cancelActiveTurn: async (sessionId) => {
    const live = get().liveTurns[sessionId]
    if (!live) return
    try {
      await get().client.command({ op: 'cancel_turn', session_id: sessionId, turn_id: live.turn_id })
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  switchTurnBackend: async (sessionId, botId, backendId, modelId, policy) => {
    const live = get().liveTurns[sessionId]
    try {
      await get().client.command({
        op: 'switch_turn_backend',
        session_id: sessionId,
        turn_id: live?.status === 'streaming' ? live.turn_id : null,
        bot_id: botId,
        target_backend_id: backendId,
        target_model_id: modelId,
        policy,
      })
      set((s) => ({
        overrideBackendBySession: {
          ...s.overrideBackendBySession,
          // abort_and_handoff applies immediately to the in-flight turn -> clear any residual next-turn override;
          // next_turn_only stages the one-shot override for the next sendMessage (which clears it on accept).
          [sessionId]: policy === 'next_turn_only' ? { backend_id: backendId, model_id: modelId } : null,
        },
      }))
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  applyStreamDelta: (delta) => {
    const sessionId = delta.kind === 'switchover' ? delta.trace.session_id : delta.session_id
    const state = get()

    // Strict session isolation: never bleed deltas from a different session into the active view.
    if (state.activeSessionId && sessionId !== state.activeSessionId) {
      return
    }

    if (delta.kind === 'switchover') {
      set((s) => {
        const snap = s.snapshots[sessionId]
        const nextSnapshots = { ...s.snapshots }
        // Stream delta.seq is independent from ledger entry.seq; dedupe switchover notices by
        // (turn_id, from_attempt_epoch, to_attempt_epoch) and do not mutate ledger head_seq.
        if (snap) {
          const alreadyRecorded = snap.entries.some(
            (e) =>
              e.kind.kind === 'switchover_notice' &&
              e.kind.trace.turn_id === delta.trace.turn_id &&
              e.kind.trace.from_attempt_epoch === delta.trace.from_attempt_epoch &&
              e.kind.trace.to_attempt_epoch === delta.trace.to_attempt_epoch,
          )
          if (!alreadyRecorded) {
            const nextDisplaySeq =
              snap.entries.reduce((max, e) => (e.seq > max ? e.seq : max), snap.head_seq) + 1
            nextSnapshots[sessionId] = {
              ...snap,
              entries: [
                ...snap.entries,
                {
                  seq: nextDisplaySeq,
                  session_id: sessionId,
                  timestamp_ms: delta.trace.timestamp_ms,
                  kind: { kind: 'switchover_notice', trace: delta.trace },
                },
              ],
            }
          }
        }
        const existingLive = s.liveTurns[sessionId]
        const nextLive =
          existingLive && existingLive.turn_id === delta.trace.turn_id
            ? {
                ...existingLive,
                attempt_epoch: Math.max(existingLive.attempt_epoch, delta.trace.to_attempt_epoch),
                backend_id: delta.trace.to_backend_id ?? existingLive.backend_id,
                model_id: delta.trace.to_model_id ?? existingLive.model_id,
              }
            : existingLive
        return {
          snapshots: nextSnapshots,
          liveTurns: nextLive ? { ...s.liveTurns, [sessionId]: nextLive } : s.liveTurns,
        }
      })
      return
    }

    const existing = state.liveTurns[sessionId]
    // Race guard: reject stale attempt_epoch or duplicate/out-of-order seq for same turn & epoch.
    if (existing && existing.turn_id === delta.turn_id) {
      if (delta.attempt_epoch < existing.attempt_epoch) return
      if (delta.attempt_epoch === existing.attempt_epoch && delta.seq <= existing.last_seq) return
    }

    switch (delta.kind) {
      case 'turn_started': {
        const fresh: LiveTurnState = {
          session_id: sessionId,
          turn_id: delta.turn_id,
          bot_id: delta.bot_id,
          attempt_epoch: delta.attempt_epoch,
          last_seq: delta.seq,
          backend_id: delta.backend_id,
          model_id: delta.model_id,
          text: '',
          reasoning: '',
          reasoning_elapsed_ms: 0,
          live_tok_per_sec: null,
          tool_receipts: [],
          status: 'streaming',
          error: null,
        }
        set((s) => ({
          liveTurns: { ...s.liveTurns, [sessionId]: fresh },
          sessions: s.sessions.map((x) => (x.session_id === sessionId ? { ...x, is_running: true } : x)),
        }))
        break
      }

      case 'reasoning_delta': {
        set((s) => {
          const cur = s.liveTurns[sessionId]
          if (!cur || cur.turn_id !== delta.turn_id) return s
          if (delta.attempt_epoch < cur.attempt_epoch) return s
          return {
            liveTurns: {
              ...s.liveTurns,
              [sessionId]: {
                ...cur,
                attempt_epoch: delta.attempt_epoch,
                last_seq: delta.seq,
                reasoning: cur.reasoning + delta.delta,
                reasoning_elapsed_ms: delta.elapsed_ms,
                live_tok_per_sec: delta.live_tok_per_sec ?? cur.live_tok_per_sec,
              },
            },
          }
        })
        break
      }

      case 'tool_event': {
        set((s) => {
          const cur = s.liveTurns[sessionId]
          if (!cur || cur.turn_id !== delta.turn_id) return s
          if (delta.attempt_epoch < cur.attempt_epoch) return s
          const idx = cur.tool_receipts.findIndex((r) => r.call_id === delta.receipt.call_id)
          const receipts = [...cur.tool_receipts]
          if (idx >= 0) receipts[idx] = delta.receipt
          else receipts.push(delta.receipt)
          return {
            liveTurns: {
              ...s.liveTurns,
              [sessionId]: {
                ...cur,
                attempt_epoch: delta.attempt_epoch,
                last_seq: delta.seq,
                tool_receipts: receipts,
              },
            },
          }
        })
        break
      }

      case 'text_delta': {
        set((s) => {
          const cur = s.liveTurns[sessionId]
          if (!cur || cur.turn_id !== delta.turn_id) return s
          if (delta.attempt_epoch < cur.attempt_epoch) return s
          const resetText = delta.attempt_epoch > cur.attempt_epoch ? '' : cur.text
          return {
            liveTurns: {
              ...s.liveTurns,
              [sessionId]: {
                ...cur,
                attempt_epoch: delta.attempt_epoch,
                last_seq: delta.seq,
                text: resetText + delta.delta,
              },
            },
          }
        })
        break
      }

      case 'turn_completed': {
        set((s) => {
          const nextLive = { ...s.liveTurns }
          delete nextLive[sessionId]
          return {
            liveTurns: nextLive,
            sessions: s.sessions.map((x) => (x.session_id === sessionId ? { ...x, is_running: false } : x)),
          }
        })
        void get()
          .refreshSessionSnapshot(sessionId)
          .finally(() => {
            // D42-1: Auto-relay next queued message once active turn completes and snapshot refreshes.
            if ((get().queuedMessagesBySession[sessionId]?.length ?? 0) > 0 && !get().liveTurns[sessionId]) {
              void get().relayNextQueuedMessage(sessionId)
            }
          })
        break
      }

      case 'turn_failed': {
        set((s) => {
          const nextLive = { ...s.liveTurns }
          delete nextLive[sessionId]
          return {
            liveTurns: nextLive,
            sessionErrors: {
              ...s.sessionErrors,
              [sessionId]: { session_id: sessionId, turn_id: delta.turn_id, error: delta.error },
            },
            sessions: s.sessions.map((x) => (x.session_id === sessionId ? { ...x, is_running: false } : x)),
          }
        })
        break
      }

      case 'turn_cancelled': {
        set((s) => {
          const nextLive = { ...s.liveTurns }
          delete nextLive[sessionId]
          return {
            liveTurns: nextLive,
            sessions: s.sessions.map((x) => (x.session_id === sessionId ? { ...x, is_running: false } : x)),
          }
        })
        break
      }
    }
  },

  selectBot: (selectedBotId) => set({ selectedBotId, selectedGroupId: null, soulPolishPreview: null }),
  selectGroup: (selectedGroupId) => set({ selectedGroupId, selectedBotId: null, soulPolishPreview: null }),

  startComposeDraft: async (prompt, preferredKind = null) => {
    const trimmed = prompt.trim()
    if (!trimmed) return
    const { client } = get()
    set({
      composeLoading: true,
      composeCancelling: false,
      composeCancelled: false,
      composeError: null,
      composeDraft: null,
      composeDraftId: null,
    })

    if (subRegistry.draftSub) {
      await subRegistry.draftSub.unsubscribe().catch(() => {})
      subRegistry.draftSub = null
      subRegistry.draftSubDraftId = null
    }

    try {
      const res = await client.command({
        op: 'start_compose_draft',
        request: {
          prompt: trimmed,
          preferred_kind: preferredKind,
          workspace_scope_id: null,
          preferred_backend_id: null,
        },
      })
      if (res.op === 'compose_draft_started') {
        const draftId = res.draft_id
        set({ composeDraftId: draftId })
        const handle = await client.subscribe(
          { kind: 'compose_draft', draft_id: draftId },
          {
            onEvent: (payload) => {
              if (payload.channel !== 'compose_draft') return
              const ev = payload.event
              // Monotonic anti-resurrection fence (W1W-SCOPE-DAEMON): once draft_id is in
              // cancelledDraftIds, discard ANY late draft_delta / draft_ready and silently absorb
              // duplicate user_cancelled terminal events.
              if (get().cancelledDraftIds.has(ev.draft_id)) return
              if (ev.draft_id !== get().composeDraftId) return
              if (ev.kind === 'draft_delta') {
                set({ composeDraft: ev.partial, composeLoading: true, composeCancelled: false })
              } else if (ev.kind === 'draft_ready') {
                set({ composeDraft: ev.draft, composeLoading: false, composeCancelled: false })
              } else if (ev.kind === 'draft_failed') {
                if (ev.error.code === 'user_cancelled') {
                  finalizeComposeDraftCancelled(ev.draft_id)
                } else {
                  set({ composeError: ev.error, composeLoading: false, composeCancelled: false })
                }
              }
            },
            onError: (error) => {
              if (get().cancelledDraftIds.has(draftId)) return
              if (error.code === 'user_cancelled') {
                finalizeComposeDraftCancelled(draftId)
                return
              }
              set({ composeError: error, composeLoading: false })
            },
          },
          { sinceSeq: null },
        )
        // If cancelled while subscribe was awaiting, immediately tear down the new subscription.
        if (get().cancelledDraftIds.has(draftId) || get().composeDraftId !== draftId) {
          await handle.unsubscribe().catch(() => {})
          return
        }
        subRegistry.draftSub = handle
        subRegistry.draftSubDraftId = draftId
      }
    } catch (err) {
      set({ composeLoading: false, composeDraftId: null, composeError: normalizeProtocolError(err) })
    }
  },

  updateComposeDraft: (composeDraft) => set({ composeDraft }),

  cancelComposeDraft: async () => {
    const { client, composeDraftId, composeDraft } = get()
    const draftId = composeDraftId ?? composeDraft?.draft_id ?? null
    if (!draftId) {
      if (subRegistry.draftSub) {
        const prev = subRegistry.draftSub
        subRegistry.draftSub = null
        subRegistry.draftSubDraftId = null
        await prev.unsubscribe().catch(() => {})
      }
      set({
        composeDraft: null,
        composeDraftId: null,
        composeLoading: false,
        composeCancelling: false,
        composeError: null,
      })
      return true
    }

    // Already cancelled (e.g., draft_failed(user_cancelled) arrived first) -> idempotent no-op.
    if (get().cancelledDraftIds.has(draftId)) {
      finalizeComposeDraftCancelled(draftId)
      return true
    }

    set({ composeCancelling: true, composeError: null })
    try {
      const res = await client.command({
        op: 'cancel_composer_draft',
        draft_id: draftId,
      })
      if (res.op === 'composer_draft_cancelled') {
        finalizeComposeDraftCancelled(res.draft_id)
        return true
      }
      set({ composeCancelling: false })
      return false
    } catch (err) {
      // If stream delivered draft_failed(user_cancelled) while cancel command was in flight, absorb idempotently.
      if (get().cancelledDraftIds.has(draftId)) {
        finalizeComposeDraftCancelled(draftId)
        return true
      }
      const error = normalizeProtocolError(err)
      set({ composeCancelling: false, composeError: error })
      pushErrorToast(error)
      return false
    }
  },

  confirmComposeDraft: async (startSession = true) => {
    const { client, composeDraft } = get()
    if (!composeDraft) return
    try {
      const res = await client.command({
        op: 'confirm_compose_draft',
        request: {
          draft_id: composeDraft.draft_id,
          edited_draft: composeDraft,
          start_session: startSession,
        },
      })
      if (res.op === 'compose_draft_confirmed') {
        if (subRegistry.draftSub) {
          await subRegistry.draftSub.unsubscribe().catch(() => {})
          subRegistry.draftSub = null
          subRegistry.draftSubDraftId = null
        }
        const [botsRes, groupsRes, chainsRes, sessRes] = await Promise.all([
          client.query({ op: 'list_bots' }),
          client.query({ op: 'list_groups' }),
          client.query({ op: 'list_fallback_chains' }),
          client.query({ op: 'list_sessions', search: null, limit: 100 }),
        ])
        set({
          composeDraft: null,
          composeDraftId: null,
          composeLoading: false,
          composeCancelling: false,
          composeCancelled: false,
          bots: botsRes.op === 'bot_list' ? botsRes.bots : get().bots,
          groups: groupsRes.op === 'group_list' ? groupsRes.groups : get().groups,
          fallbackChains: chainsRes.op === 'fallback_chain_list' ? chainsRes.chains : get().fallbackChains,
          sessions: sessRes.op === 'session_list' ? sessRes.sessions : get().sessions,
        })
        if (res.started_session) {
          set({ activeView: 'chat' })
          await get().selectSession(res.started_session.session_id)
        } else if (res.created_group) {
          set({ selectedGroupId: res.created_group.group_id, selectedBotId: null })
        } else if (res.created_bots[0]) {
          set({ selectedBotId: res.created_bots[0].bot_id, selectedGroupId: null })
        }
      }
    } catch (err) {
      set({ composeError: normalizeProtocolError(err) })
    }
  },

  saveBotIdentityAndSoul: async (botId, displayName, markdown) => {
    const { client, bots } = get()
    const bot = bots.find((b) => b.bot_id === botId)
    if (!bot) return false
    try {
      if (displayName.trim() && displayName.trim() !== bot.display_name) {
        await client.command({
          op: 'upsert_bot',
          bot_id: bot.bot_id,
          display_name: displayName.trim(),
          color_token: bot.color_token,
          soul_markdown: markdown,
          fallback_chain_id: bot.fallback_chain_id,
          tool_permissions: bot.tool_permissions,
        })
      } else {
        await client.command({
          op: 'update_bot_soul',
          bot_id: bot.bot_id,
          expected_soul_rev: bot.soul.soul_rev,
          markdown,
        })
      }
      const botsRes = await client.query({ op: 'list_bots' })
      if (botsRes.op === 'bot_list') {
        set((s) => ({
          bots: botsRes.bots,
          soulPolishPreview: null,
          overrideBackendBySession: pruneInvalidOverrides(
            s.overrideBackendBySession,
            s.sessions,
            s.snapshots,
            botsRes.bots,
            s.groups,
            s.fallbackChains,
          ),
        }))
      }
      return true
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  updateBotFallbackChain: async (botId, chainId) => {
    const { client, bots } = get()
    const bot = bots.find((b) => b.bot_id === botId)
    if (!bot) return false
    try {
      const res = await client.command({
        op: 'upsert_bot',
        bot_id: bot.bot_id,
        display_name: bot.display_name,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: chainId,
        tool_permissions: bot.tool_permissions,
      })
      if (res.op === 'bot_saved') {
        set((s) => {
          const nextBots = s.bots.map((b) => (b.bot_id === res.bot.bot_id ? res.bot : b))
          return {
            bots: nextBots,
            overrideBackendBySession: pruneInvalidOverrides(
              s.overrideBackendBySession,
              s.sessions,
              s.snapshots,
              nextBots,
              s.groups,
              s.fallbackChains,
            ),
          }
        })
        return true
      }
      return false
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  polishBotSoul: async (botId, mode) => {
    try {
      const res = await get().client.command({ op: 'polish_bot_soul', bot_id: botId, mode })
      if (res.op === 'bot_soul_polished') {
        set({ soulPolishPreview: res.result })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  clearSoulPolishPreview: () => set({ soulPolishPreview: null }),

  createManualBot: async (displayName) => {
    const { client, fallbackChains } = get()
    const chainId = fallbackChains[0]?.chain_id ?? 'chain-primary'
    try {
      const res = await client.command({
        op: 'upsert_bot',
        bot_id: null,
        display_name: displayName.trim() || 'New Bot',
        color_token: 'c5',
        soul_markdown: `# ${displayName.trim() || 'New Bot'}\n\nDescribe this Bot's responsibilities and boundaries.`,
        fallback_chain_id: chainId,
        tool_permissions: { kind: 'standard_workspace' },
      })
      if (res.op === 'bot_saved') {
        set((s) => ({
          bots: [...s.bots, res.bot],
          selectedBotId: res.bot.bot_id,
          selectedGroupId: null,
        }))
        return res.bot
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  renameBot: async (botId, displayName) => {
    const trimmed = displayName.trim()
    if (!trimmed) return false
    const { client, bots } = get()
    const bot = bots.find((b) => b.bot_id === botId)
    if (!bot) return false
    try {
      const res = await client.command({
        op: 'upsert_bot',
        bot_id: bot.bot_id,
        display_name: trimmed,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: bot.fallback_chain_id,
        tool_permissions: bot.tool_permissions,
      })
      if (res.op === 'bot_saved') {
        set((s) => ({
          bots: s.bots.map((b) => (b.bot_id === botId ? res.bot : b)),
        }))
        return true
      }
      return false
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  deleteBot: async (botId) => {
    const { client, bots } = get()
    const existing = bots.find((b) => b.bot_id === botId)
    if (!existing) return null
    try {
      const res = await client.command({ op: 'delete_bot', bot_id: botId })
      if (res.op === 'bot_deleted') {
        set((s) => {
          const nextBots = s.bots.filter((b) => b.bot_id !== botId)
          const nextSelectedBotId =
            s.selectedBotId === botId ? (nextBots[0]?.bot_id ?? null) : s.selectedBotId
          return {
            bots: nextBots,
            selectedBotId: nextSelectedBotId,
            overrideBackendBySession: pruneInvalidOverrides(
              s.overrideBackendBySession,
              s.sessions,
              s.snapshots,
              nextBots,
              s.groups,
              s.fallbackChains,
            ),
          }
        })
        return existing
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  restoreBot: async (bot) => {
    const { client } = get()
    try {
      const res = await client.command({
        op: 'upsert_bot',
        bot_id: bot.bot_id,
        display_name: bot.display_name,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: bot.fallback_chain_id,
        tool_permissions: bot.tool_permissions,
      })
      if (res.op === 'bot_saved') {
        set((s) => ({
          bots: [...s.bots.filter((b) => b.bot_id !== res.bot.bot_id), res.bot],
          selectedBotId: res.bot.bot_id,
          selectedGroupId: null,
        }))
        return res.bot
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  createManualGroup: async (displayName) => {
    const { client, bots } = get()
    try {
      const res = await client.command({
        op: 'upsert_group',
        group_id: null,
        display_name: displayName.trim() || 'New Group',
        color_token: 'c6',
        member_bot_ids: bots.slice(0, 2).map((b) => b.bot_id),
        policy: { routing_mode: { kind: 'smart_route', max_active_bots: 2 }, max_bot_hops: 3 },
      })
      if (res.op === 'group_saved') {
        set((s) => ({
          groups: [...s.groups, res.group],
          selectedGroupId: res.group.group_id,
          selectedBotId: null,
        }))
        return res.group
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  renameGroup: async (groupId, displayName) => {
    const trimmed = displayName.trim()
    if (!trimmed) return false
    const { client, groups } = get()
    const group = groups.find((g) => g.group_id === groupId)
    if (!group) return false
    try {
      const res = await client.command({
        op: 'upsert_group',
        group_id: group.group_id,
        display_name: trimmed,
        color_token: group.color_token,
        member_bot_ids: group.member_bot_ids,
        policy: group.policy,
      })
      if (res.op === 'group_saved') {
        set((s) => ({
          groups: s.groups.map((g) => (g.group_id === groupId ? res.group : g)),
        }))
        return true
      }
      return false
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  deleteGroup: async (groupId) => {
    const { client, groups } = get()
    const existing = groups.find((g) => g.group_id === groupId)
    if (!existing) return null
    try {
      const res = await client.command({ op: 'delete_group', group_id: groupId })
      if (res.op === 'group_deleted') {
        set((s) => {
          const nextGroups = s.groups.filter((g) => g.group_id !== groupId)
          const nextSelectedGroupId =
            s.selectedGroupId === groupId ? (nextGroups[0]?.group_id ?? null) : s.selectedGroupId
          return {
            groups: nextGroups,
            selectedGroupId: nextSelectedGroupId,
            selectedBotId: nextSelectedGroupId ? null : (s.selectedBotId ?? s.bots[0]?.bot_id ?? null),
            overrideBackendBySession: pruneInvalidOverrides(
              s.overrideBackendBySession,
              s.sessions,
              s.snapshots,
              s.bots,
              nextGroups,
              s.fallbackChains,
            ),
          }
        })
        return existing
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  restoreGroup: async (group) => {
    const { client } = get()
    try {
      const res = await client.command({
        op: 'upsert_group',
        group_id: group.group_id,
        display_name: group.display_name,
        color_token: group.color_token,
        member_bot_ids: group.member_bot_ids,
        policy: group.policy,
      })
      if (res.op === 'group_saved') {
        set((s) => ({
          groups: [...s.groups.filter((g) => g.group_id !== res.group.group_id), res.group],
          selectedGroupId: res.group.group_id,
          selectedBotId: null,
        }))
        return res.group
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  saveGroup: async (groupId, displayName, memberBotIds, policy) => {
    const { client, groups } = get()
    const existing = groups.find((g) => g.group_id === groupId)
    try {
      const res = await client.command({
        op: 'upsert_group',
        group_id: groupId,
        display_name: displayName,
        color_token: existing?.color_token ?? 'c6',
        member_bot_ids: memberBotIds,
        policy,
      })
      if (res.op === 'group_saved') {
        set((s) => {
          const nextGroups = s.groups.map((g) => (g.group_id === groupId ? res.group : g))
          return {
            groups: nextGroups,
            overrideBackendBySession: pruneInvalidOverrides(
              s.overrideBackendBySession,
              s.sessions,
              s.snapshots,
              s.bots,
              nextGroups,
              s.fallbackChains,
            ),
          }
        })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  saveFallbackChain: async (chainId, name, shared, slots) => {
    try {
      const res = await get().client.command({
        op: 'upsert_fallback_chain',
        chain_id: chainId,
        name,
        shared,
        slots,
      })
      if (res.op === 'fallback_chain_saved') {
        set((s) => {
          const exists = s.fallbackChains.some((c) => c.chain_id === res.chain.chain_id)
          const nextChains = exists
            ? s.fallbackChains.map((c) => (c.chain_id === res.chain.chain_id ? res.chain : c))
            : [...s.fallbackChains, res.chain]
          return {
            fallbackChains: nextChains,
            // W1W-RECHECK Defect 2: immediately clear any session override invalidated by chain edits.
            overrideBackendBySession: pruneInvalidOverrides(
              s.overrideBackendBySession,
              s.sessions,
              s.snapshots,
              s.bots,
              s.groups,
              nextChains,
            ),
          }
        })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  deleteFallbackChain: async (chainId) => {
    try {
      const res = await get().client.command({
        op: 'delete_fallback_chain',
        chain_id: chainId,
      })
      if (res.op === 'fallback_chain_deleted') {
        set((s) => {
          const nextChains = s.fallbackChains.filter((c) => c.chain_id !== res.chain_id)
          return {
            fallbackChains: nextChains,
            // W1W-RECHECK Defect 2: immediately clear any session override invalidated by chain deletion.
            overrideBackendBySession: pruneInvalidOverrides(
              s.overrideBackendBySession,
              s.sessions,
              s.snapshots,
              s.bots,
              s.groups,
              nextChains,
            ),
          }
        })
        return true
      }
      return false
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  refreshMemories: async (scope = null) => {
    try {
      const res = await get().client.query({
        op: 'query_memories',
        scope,
        search: null,
        include_tombstoned: false,
      })
      if (res.op === 'memory_list') {
        set({ memories: res.entries })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  upsertMemory: async (scope, kind, content, pinned, memoryId = null) => {
    if (!content.trim()) return
    try {
      const res = await get().client.command({
        op: 'upsert_memory',
        memory_id: memoryId,
        scope,
        kind,
        content: content.trim(),
        pinned,
      })
      if (res.op === 'memory_saved') {
        set((s) => {
          const exists = s.memories.some((m) => m.memory_id === res.entry.memory_id)
          return {
            memories: exists
              ? s.memories.map((m) => (m.memory_id === res.entry.memory_id ? res.entry : m))
              : [res.entry, ...s.memories],
          }
        })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  toggleMemoryPinned: async (memoryId, pinned) => {
    try {
      const res = await get().client.command({ op: 'set_memory_pinned', memory_id: memoryId, pinned })
      if (res.op === 'memory_saved') {
        set((s) => ({
          memories: s.memories.map((m) => (m.memory_id === memoryId ? res.entry : m)),
        }))
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  deleteMemory: async (memoryId) => {
    try {
      const res = await get().client.command({ op: 'delete_memory', memory_id: memoryId })
      if (res.op === 'memory_deleted') {
        set((s) => ({ memories: s.memories.filter((m) => m.memory_id !== memoryId) }))
        return true
      }
      return false
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  undoDeleteMemory: async (memoryId) => {
    try {
      const res = await get().client.command({ op: 'undo_delete_memory', memory_id: memoryId })
      if (res.op === 'memory_restored') {
        set((s) => ({
          memories: [res.entry, ...s.memories.filter((m) => m.memory_id !== res.entry.memory_id)],
        }))
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  setBackendFilter: (backendFilter) => set({ backendFilter }),

  probeAllBackends: async (options) => {
    const shouldNotify = options?.notify ?? true
    set({ probingBackends: true })
    try {
      const res = await get().client.command({
        op: 'probe_all_backends',
        include_login_shell_path: true,
      })
      if (res.op === 'backends_probed') {
        set({ backends: res.backends, probingBackends: false })
        if (shouldNotify) {
          const ready = res.backends.filter((b) => b.ui_status.primary === 'ready').length
          const needsAuth = res.backends.filter((b) => b.ui_status.primary === 'unauthenticated').length
          get().pushToast({
            tone: 'ok',
            text: i18n.t('engines.probeCompleteToast', { ready, needsAuth }),
          })
        }
        return res.backends
      } else {
        set({ probingBackends: false })
        return null
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      set({ probingBackends: false })
      pushErrorToast(error)
      return null
    }
  },

  guideBackend: async (backendId, action) => {
    try {
      const res = await get().client.command({ op: 'guide_backend', backend_id: backendId, action })
      if (res.op === 'backend_guide_result') {
        const listRes = await get().client.query({ op: 'list_backends', kind_filter: null }).catch(() => null)
        if (listRes && listRes.op === 'backend_list') {
          set({ backends: listRes.backends })
        }
        return { ok: true, result: res.result }
      }
      const error: ProtocolError = {
        code: 'invalid_frame',
        message: `Unexpected command acknowledgement: ${res.op}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      }
      pushErrorToast(error)
      return { ok: false, error }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return { ok: false, error }
    }
  },

  bindBackendCredential: async (backendId, credentialHandleId, redactedFingerprint) => {
    const trimmedHandle = credentialHandleId.trim()
    const trimmedFingerprint = redactedFingerprint.trim()
    if (!trimmedHandle || !trimmedFingerprint) {
      const error: ProtocolError = {
        code: 'validation_failed',
        message: i18n.t('engines.guideCredentialMissingFields'),
        retryable: false,
        recovery_action: { kind: 'none' },
      }
      pushErrorToast(error)
      return { ok: false, error }
    }
    try {
      const res = await get().client.command({
        op: 'bind_backend_credential',
        backend_id: backendId,
        credential_handle_id: trimmedHandle,
        redacted_fingerprint: trimmedFingerprint,
      })
      if (res.op !== 'backend_credential_bound') {
        const error: ProtocolError = {
          code: 'invalid_frame',
          message: `Unexpected command acknowledgement: ${res.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        }
        pushErrorToast(error)
        return { ok: false, error }
      }
      const listRes = await get().client.query({ op: 'list_backends', kind_filter: null }).catch(() => null)
      if (listRes && listRes.op === 'backend_list') {
        set({ backends: listRes.backends })
      }
      return { ok: true }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return { ok: false, error }
    }
  },

  setUsageWindow: async (usageWindow) => {
    set({ usageWindow })
    await get().refreshUsageReport(usageWindow, get().usageDimension)
  },

  setUsageDimension: async (usageDimension) => {
    set({ usageDimension })
    await get().refreshUsageReport(get().usageWindow, usageDimension)
  },

  refreshUsageReport: async (window = get().usageWindow, dimension = get().usageDimension) => {
    try {
      const res = await get().client.query({ op: 'get_usage_report', window, dimension })
      if (res.op === 'usage_report') {
        set({ usageReport: res.report })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
    }
  },

  exportUsageReport: async (format) => {
    try {
      const res = await get().client.query({
        op: 'export_usage_report',
        window: get().usageWindow,
        format,
      })
      if (res.op === 'usage_export') {
        set({ lastExport: res.export })
        return res.export
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return null
    }
  },

  applyCuaEmergencyStopAck: (ack, source) => {
    const scopeLabel =
      ack.scope === 'local_cua_and_browser_write_leases'
        ? i18n.t('cua.scopeLocalAndBrowser')
        : i18n.t('cua.scopeSessionOnly')

    if (ack.outcome === 'stopped') {
      // ONLY confirmed `stopped` transitions CUA run into paused_for_decision / aborted.
      set((s) => ({
        cuaError: null,
        lastCuaStopAck: ack,
        lastCuaStopSource: source,
        cuaSnapshot: s.cuaSnapshot
          ? { ...s.cuaSnapshot, state: ack.state }
          : s.cuaSnapshot,
        cuaAnnouncement: i18n.t('cua.stopAnnounce', {
          ms: ack.frozen_within_ms,
          scope: scopeLabel,
          count: ack.affected_run_count,
        }),
      }))
      return { ok: true, frozenMs: ack.frozen_within_ms, ack }
    }

    if (ack.outcome === 'draining') {
      // Draining is strictly in-progress: NEVER transition cuaSnapshot.state to paused/aborted.
      set({
        cuaError: null,
        lastCuaStopAck: ack,
        lastCuaStopSource: source,
        cuaAnnouncement: i18n.t('cua.stopDrainingAnnounce', {
          scope: scopeLabel,
          count: ack.affected_run_count,
        }),
      })
      return { ok: true, frozenMs: ack.frozen_within_ms, ack }
    }

    if (ack.outcome === 'quarantined') {
      // Quarantined requires manual verification: NEVER display ordinary paused state.
      set({
        cuaError: null,
        lastCuaStopAck: ack,
        lastCuaStopSource: source,
        cuaAnnouncement: i18n.t('cua.stopQuarantinedAnnounce', {
          scope: scopeLabel,
          count: ack.affected_run_count,
          reason: ack.reason ?? i18n.t('cua.outcomeQuarantined'),
        }),
      })
      return { ok: false, frozenMs: ack.frozen_within_ms, ack }
    }

    // Fail-closed: `rejected` MUST keep the running CUA state untouched and surface explicit error + assertive live alert.
    const reasonText = ack.reason || i18n.t('cua.outcomeRejected')
    const error: ProtocolError = {
      code: 'cua_unsupported',
      message: reasonText,
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    set({
      lastCuaStopAck: ack,
      lastCuaStopSource: source,
      cuaError: error,
      cuaAnnouncement: i18n.t('cua.stopFailedAnnounce', { message: reasonText }),
    })
    return { ok: false, ack, error }
  },

  emergencyStopCua: async () => {
    const { client, activeSessionId } = get()
    set({ cuaError: null })
    try {
      const res = await client.command({
        op: 'emergency_stop_cua',
        session_id: activeSessionId,
      })
      if (res.op === 'cua_emergency_stopped') {
        return get().applyCuaEmergencyStopAck(res.ack, 'ui_button')
      }
      return { ok: false }
    } catch (err) {
      // Fail-closed: NEVER optimistically transition cuaSnapshot.state to paused/aborted on error!
      const error = normalizeProtocolError(err)
      set({
        cuaError: error,
        cuaAnnouncement: i18n.t('cua.stopFailedAnnounce', { message: error.message }),
      })
      return { ok: false, error }
    }
  },

  controlCuaRun: async (action) => {
    const { client, cuaSnapshot } = get()
    if (!cuaSnapshot) return
    set({ cuaError: null })
    try {
      const res = await client.command({
        op: 'control_cua_run',
        cua_run_id: cuaSnapshot.cua_run_id,
        action,
      })
      if (res.op === 'cua_control_ack') {
        set({ cuaSnapshot: res.snapshot, lastCuaStopAck: null, lastCuaStopSource: null })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      set({ cuaError: error })
    }
  },

  clearCuaError: () => set({ cuaError: null }),
  clearLastCuaStopAck: () => set({ lastCuaStopAck: null, lastCuaStopSource: null }),

  refreshDebugLogStatus: async () => {
    set({ debugLogLoading: true })
    try {
      const res = await get().client.query({ op: 'debug_log_status' })
      if (res.op === 'debug_log_status') {
        set({ debugLogStatus: res.status, debugLogLoading: false })
      } else {
        set({ debugLogLoading: false })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      set({ debugLogLoading: false })
      pushErrorToast(error)
    }
  },

  setDebugLogging: async (enabled) => {
    set({ debugLogToggling: true })
    try {
      const res = await get().client.command({ op: 'set_debug_logging', enabled })
      if (res.op === 'debug_logging_updated') {
        set((s) => ({
          debugLogToggling: false,
          debugLogStatus: s.debugLogStatus
            ? { ...s.debugLogStatus, enabled: res.enabled }
            : s.debugLogStatus,
        }))
        await get().refreshDebugLogStatus()
        get().pushToast({
          tone: 'ok',
          text: res.enabled ? i18n.t('debugLogs.toastEnabled') : i18n.t('debugLogs.toastDisabled'),
        })
      } else {
        set({ debugLogToggling: false })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      set({ debugLogToggling: false })
      pushErrorToast(error)
    }
  },

  exportDebugBundle: async (workspaceScopeId = null) => {
    const state = get()
    const status = state.debugLogStatus
    // Strict scope_id passthrough + active binding guard (D20 / W1W-SCOPE):
    // Reject unrecognized scopes AND any workspace_scope_id that is no longer an actively bound workspace.
    if (workspaceScopeId !== null) {
      const activeBound = state.boundWorkspacesLoaded
        ? state.boundWorkspaces
        : collectTrustedWorkspaces(state.sessions, state.snapshots, state.boundWorkspaces)
      const inDebugStatus = !status || status.workspaces.some((w) => w.workspace_scope_id === workspaceScopeId)
      const inActiveBound = activeBound.some((w) => w.scope_id === workspaceScopeId)
      if (!inDebugStatus || !inActiveBound) {
        get().pushToast({ tone: 'err', text: i18n.t('debugLogs.invalidScopeError') })
        return null
      }
    }
    // P1-5: Pre-check empty 0 B debug log state -> show calm neutral notice instead of green "Exported 0 B".
    const precheckBytes =
      workspaceScopeId !== null
        ? status?.workspaces.find((w) => w.workspace_scope_id === workspaceScopeId)?.bytes
        : status?.total_bytes
    if (status && precheckBytes === 0) {
      set({ debugLogExporting: null, lastDebugBundleExport: null, debugBundleEmptyNotice: true })
      get().pushToast({ tone: 'info', text: i18n.t('debugLogs.exportEmptyNotice') })
      return null
    }
    const key = workspaceScopeId ?? 'all'
    set({ debugLogExporting: key, debugBundleEmptyNotice: false })
    try {
      const res = await get().client.command({
        op: 'export_debug_bundle',
        workspace_scope_id: workspaceScopeId,
      })
      if (res.op === 'debug_bundle_exported') {
        if (res.bytes === 0) {
          set({ debugLogExporting: null, lastDebugBundleExport: null, debugBundleEmptyNotice: true })
          get().pushToast({ tone: 'info', text: i18n.t('debugLogs.exportEmptyNotice') })
          return null
        }
        const exported = {
          archive_path: res.archive_path,
          bytes: res.bytes,
          redacted: res.redacted,
        }
        set({ debugLogExporting: null, lastDebugBundleExport: exported, debugBundleEmptyNotice: false })
        get().pushToast({
          tone: 'ok',
          text: res.redacted
            ? i18n.t('debugLogs.exportToastRedacted', {
                path: res.archive_path,
                size: formatBytes(res.bytes),
              })
            : i18n.t('debugLogs.exportToastUnredacted', {
                path: res.archive_path,
                size: formatBytes(res.bytes),
              }),
        })
        return exported
      }
      set({ debugLogExporting: null })
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      set({ debugLogExporting: null })
      pushErrorToast(error)
      return null
    }
  },

  clearDebugLogs: async (workspaceScopeId = null) => {
    const state = get()
    const status = state.debugLogStatus
    // Strict scope_id passthrough + active binding guard (D20 / W1W-SCOPE):
    // Reject unrecognized scopes AND any workspace_scope_id that is no longer an actively bound workspace.
    if (workspaceScopeId !== null) {
      const activeBound = state.boundWorkspacesLoaded
        ? state.boundWorkspaces
        : collectTrustedWorkspaces(state.sessions, state.snapshots, state.boundWorkspaces)
      const inDebugStatus = !status || status.workspaces.some((w) => w.workspace_scope_id === workspaceScopeId)
      const inActiveBound = activeBound.some((w) => w.scope_id === workspaceScopeId)
      if (!inDebugStatus || !inActiveBound) {
        get().pushToast({ tone: 'err', text: i18n.t('debugLogs.invalidScopeError') })
        return null
      }
    }
    const rawWorkspaceName = workspaceScopeId
      ? status?.workspaces.find((w) => w.workspace_scope_id === workspaceScopeId)?.display_name
      : null
    const workspaceName = workspaceScopeId
      ? readableWorkspaceDisplayName(rawWorkspaceName, i18n.t('chat.workspaceBoundLabel'))
      : null
    const key = workspaceScopeId ?? 'all'
    set({ debugLogClearing: key })
    try {
      const res = await get().client.command({
        op: 'clear_debug_logs',
        workspace_scope_id: workspaceScopeId,
      })
      if (res.op === 'debug_logs_cleared') {
        set((s) => ({
          debugLogClearing: null,
          lastDebugBundleExport: workspaceScopeId === null ? null : s.lastDebugBundleExport,
          debugBundleEmptyNotice: false,
        }))
        await get().refreshDebugLogStatus()
        get().pushToast({
          tone: 'ok',
          text: workspaceName
            ? i18n.t('debugLogs.clearWorkspaceToast', {
                workspace: workspaceName,
                size: formatBytes(res.freed_bytes),
              })
            : i18n.t('debugLogs.clearAllToast', {
                size: formatBytes(res.freed_bytes),
              }),
        })
        return res.freed_bytes
      }
      set({ debugLogClearing: null })
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      set({ debugLogClearing: null })
      pushErrorToast(error)
      return null
    }
  },

  clearDebugBundleEmptyNotice: () => set({ debugBundleEmptyNotice: false }),

  pushToast: (t) => {
    // Deduplicate active identical error toasts so repeated failures do not stack endlessly.
    if (t.tone === 'err') {
      const existing = get().toasts.find(
        (x) => x.tone === 'err' && x.text === t.text && x.code === t.code,
      )
      if (existing) return existing.id
    }
    const id = toastSeq++
    const durationMs = t.durationMs ?? (t.tone === 'err' ? ERROR_TOAST_DURATION_MS : undefined)
    set((s) => ({ toasts: [...s.toasts.slice(-4), { ...t, durationMs, id }] }))
    return id
  },

  dismissToast: (id) => set((s) => ({ toasts: s.toasts.filter((x) => x.id !== id) })),

  requestConfirm: (confirmReq) => set({ confirmReq }),
  clearConfirm: () => set({ confirmReq: null }),
  }
})

export const useUiStore = useAppStore
export { MEMORY_UNDO_WINDOW_MS }
