// Central Zustand state store for Hexagon v2 (Views 1-4 + AppShell + Transport lifecycle).
// Directly consumes zero-drift types from @hexagon/protocol-ts; only transient UI state is defined locally.
import { create } from 'zustand'
import {
  MAX_DIFF_ANNOTATIONS_PER_MESSAGE,
  MAX_PTY_INPUT_BYTES,
  MEMORY_UNDO_WINDOW_MS,
  type ActionId as ProtocolActionId,
  type AgentBackendStatus,
  type AssemblyDraft,
  type BackendId,
  type BackendKind,
  type Bot,
  type BotId,
  type CanonicalSessionSnapshot,
  type CommandId,
  type ComposeDraftKind,
  type DebugLogStatus,
  type DraftId,
  type ElementAnnotation,
  type ErrorCode,
  type FallbackChain,
  type FallbackChainId,
  type FallbackSlot,
  type Group,
  type GroupId,
  type GroupPolicy,
  type GuideAction,
  type GuideResult,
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
  type PtyInputLane, type StreamPayload,
  type PtySessionId,
  type PtySessionSummary,
  type RecoveryHumanDecision,
  type RecoveryQueueSnapshot,
  type ReplyTarget,
  type SafeU64,
  type SessionId,
  type SessionSummary,
  type SessionTarget,
  type Sha256Hex,
  type SkillBindingSummary,
  type SkillManifestSummary,
  type SoulPolishMode,
  type SoulPolishResult,
  type StreamDeltaEvent,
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
} from '@hexagon/protocol-ts'
import i18n from './i18n'
import { filterOutboundInlineAttachments, revokeAttachmentObjectUrls } from './lib/attachments'
import { formatBytes } from './lib/formatBytes'
import { enrichTurnFailedProtocolError, formatProtocolErrorMessage } from './lib/formatProtocolError'
import { inlineArtifactPool } from './components/artifacts/inlineArtifactPool'
import { clearHighlightCache } from './lib/codeHighlight'
import { clearSessionScrollAnchors } from './hooks/useStickToBottom'
import { createStreamDeltaCoalescer, pickPreferredDefaultBot, upsertSnapshotWithLru } from './stores/streamDeltaCoalescer'
import type { ComposerQueueV45Extensions, LiveTurnSlot } from './stores/composerQueueSlice'
import type { MediaAssetsV47Extensions } from './stores/mediaAssetsSlice'
import { projectPrimaryLiveTurn } from './stores/composerQueueSlice'
import type { SendMessageCommandV45 } from './lib/v45AdditiveProtocol'
import { resolveAuthoritativeDefaultEffort, toDaemonWireEffort } from './lib/vendorReasoning'
import {
  isBackendDispatchReady,
  summarizeEngineReadiness,
  type EngineReadinessSummary,
} from './components/engines/enginesHelpers'
import { isDemoBackend, normalizeBackendModels } from './components/ui/routeCascaderHelpers'
import { composeOutgoingMessage, type PastedSnippet } from './lib/markdownComposer'
import {
  collectTrustedWorkspaces,
  dedupeBoundWorkspaces,
  readableWorkspaceDisplayName,
  type BoundWorkspaceScope,
} from './lib/workspaceScope'
import { themeSlice, type ThemeSlice } from './storeTheme'
import { createW3Slice, type W3Slice } from './storeW3'
import { createBrowserCuaSlice, type BrowserCuaSlice } from './stores/browserCuaSlice'
import { createWorktreeGitHubSlice, type WorktreeGitHubSlice } from './stores/worktreeGitHubSlice'
import { createAdeP0Slice, reconcileSnapshotPlans, type AdeP0Slice } from './stores/adeP0Slice'
import { createIdeWorkspaceSlice, resolveActiveWorkspaceScopeId, type IdeWorkspaceSlice } from './stores/ideWorkspaceSlice'
import { createGitSearchSlice, type GitSearchSlice } from './stores/gitSearchSlice'
import { createSessionEpochSlice, type SessionEpochSlice } from './stores/sessionEpochSlice'
import { createMcpHooksSlice, type McpHooksSlice } from './stores/mcpHooksSlice'
import { createAskCollabSlice, type AskCollabSlice } from './stores/askCollabSlice'
import { createEnginesD61Slice, type EnginesD61Slice } from './stores/enginesD61Slice'
import { createCodeIntelPulseSlice, type CodeIntelPulseSlice } from './stores/codeIntelPulseSlice'
import { createVisualOverlaySlice, type VisualOverlaySlice } from './stores/visualOverlaySlice'
import { createWorkspaceWorkbenchSlice, type WorkspaceWorkbenchSlice } from './stores/workspaceWorkbenchSlice'
import { createAccountsSecretsSlice, type AccountsSecretsSlice } from './stores/accountsSecretsSlice'
import type { WorkbenchIdeExtensions } from './stores/workbenchSlice'
import type { ComposerSendSnapshot } from './stores/w3Types'
import { readPersistedDrafts, readPersistedStashedDrafts } from './stores/draftPersistence'
import { bindDesktopClientEventHandlers, unbindDesktopClientEventHandlers } from './stores/sessionControlSlice'
import {
  persistLastActiveSessionId, persistSidebarCollapsed, readPersistedSidebarCollapsed, resolveBootstrapSessionId,
} from './lib/uiLayoutPersistence'
import { loadFullSessionSnapshot } from './stores/sessionSnapshotLoader'
export type { BrowserCuaSlice } from './stores/browserCuaSlice'
export type {
  CreateGitHubPrResult,
  GitHubFailedCheckLogState,
  GitHubPrWatchState,
  WorktreeGitHubSlice,
} from './stores/worktreeGitHubSlice'
export type { AdeP0Slice, ManagedProcessLogState, ReviewProposedPlanOptions } from './stores/adeP0Slice'
export type { GitSearchSlice } from './stores/gitSearchSlice'
export type { SessionEpochSlice } from './stores/sessionEpochSlice'
export type { McpHooksSlice } from './stores/mcpHooksSlice'
export type { AskCollabSlice } from './stores/askCollabSlice'
export type { EnginesD61Slice } from './stores/enginesD61Slice'
export type { CodeIntelPulseSlice } from './stores/codeIntelPulseSlice'
export type { VisualOverlaySlice } from './stores/visualOverlaySlice'
export type { WorkspaceWorkbenchSlice } from './stores/workspaceWorkbenchSlice'
export type { AccountsSecretsSlice } from './stores/accountsSecretsSlice'
export type { WorkbenchIdeExtensions } from './stores/workbenchSlice'
export type {
  EnginesFilterKey,
  EnginesSubTab,
  EnginesViewMode,
  GroupReplyTarget,
  NotificationPrefs,
  PermissionMode,
  QueuedComposerMessage,
  SessionSortMode,
  SettingsTab,
  WorkbenchTab,
  WorkbenchTabKind,
} from './storeW3'
import type { ActionId } from './keymap'
import type { ToastTone } from './components/ui/sonner'
import {
  createHexClient,
  normalizeProtocolError,
  type HexClient,
  type PickWorkspaceResult,
  type ResyncNotice,
  type StreamSubscriptionHandle,
} from './transport'
import { SIDEBAR_DEFAULT_WIDTH, SIDECAR_DEFAULT_WIDTH } from './layout'
import { abortActiveDictationControl } from './stores/dictationMutex'
import {
  needsActiveRunningTurnRehydration,
  pruneLiveTurnsForResync,
  resolveActiveTurnIdForCancel,
  shouldForceSessionTimelineReplay,
  shouldResyncClearActiveSessionLiveTurns,
} from './lib/runningTurnTruth'

export type MainView = 'chat' | 'needs-you' | 'projects' | 'bots' | 'hiring' | 'usage'

export interface Toast {
  id: number
  tone: ToastTone
  icon?: 'undo'
  text: string
  code?: string
  replaceKey?: string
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

export type LiveTurnState = LiveTurnSlot

export interface SessionInlineError {
  session_id: SessionId
  turn_id?: TurnId
  bot_id?: BotId
  error: ProtocolError
}

export interface PtyTabState {
  id: PtySessionId
  title: string
  session: PtySessionSummary
  chunks: string[]
  totalChunksReceived: number
  oscEvents: Osc7501Event[]
  backpressure: PtyBackpressureNotice | null
  exited: { exit_code: number | null; cleanup: ProcessCleanupStatus } | null
}

interface SubscriptionRegistry {
  global: StreamSubscriptionHandle[]
  sessionSub: StreamSubscriptionHandle | null
  draftSub: StreamSubscriptionHandle | null
  draftSubDraftId: DraftId | null
  browserSub: StreamSubscriptionHandle | null
  browserSubSessionId: SessionId | null
  ptySubs: Map<PtySessionId, StreamSubscriptionHandle>
}

export type GuideBackendOutcome =
  | { ok: true; result: GuideResult }
  | { ok: false; error: ProtocolError }

export type BindCredentialOutcome =
  | { ok: true }
  | { ok: false; error: ProtocolError }

function applyMonotonicSnapshotPlans(
  existingSnap: CanonicalSessionSnapshot | undefined,
  incomingSnap: CanonicalSessionSnapshot,
  planVersionById: Record<string, number>,
): { snapshot: CanonicalSessionSnapshot; planVersionById: Record<string, number> } {
  const reconciled = reconcileSnapshotPlans(existingSnap?.proposed_plans, incomingSnap.proposed_plans, planVersionById)
  const snapshot =
    reconciled.plans === incomingSnap.proposed_plans
      ? incomingSnap
      : { ...incomingSnap, proposed_plans: reconciled.plans }
  return { snapshot, planVersionById: reconciled.planVersionById }
}

function hasAssistantAfterLastUser(snapshot: CanonicalSessionSnapshot | undefined): boolean {
  const entries = snapshot?.entries
  if (!entries || entries.length === 0) return false
  // Truncated/incomplete history cannot prove the trailing user turn is unanswered;
  // returning true suppresses false stale-turn failure states while live turn_failed still fires.
  if (snapshot.truncated || snapshot.head_seq > entries[entries.length - 1].seq) {
    return true
  }
  let lastUserIdx = -1
  for (let i = entries.length - 1; i >= 0; i -= 1) {
    if (entries[i].kind.kind === 'user_message') {
      lastUserIdx = i
      break
    }
  }
  if (lastUserIdx < 0) return false
  for (let i = lastUserIdx + 1; i < entries.length; i += 1) {
    if (entries[i].kind.kind === 'assistant_message') return true
  }
  return false
}

function clearSessionError(
  sessionErrors: Record<SessionId, SessionInlineError | null>,
  sessionId: SessionId,
): Record<SessionId, SessionInlineError | null> {
  if (!(sessionId in sessionErrors)) return sessionErrors
  const next = { ...sessionErrors }
  delete next[sessionId]
  return next
}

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

function upsertById<T>(
  items: T[],
  incoming: readonly T[],
  getId: (item: T) => string,
  prependNew = false,
): T[] {
  if (incoming.length === 0) return items
  const byId = new Map(incoming.map((item) => [getId(item), item] as const))
  const seen = new Set<string>()
  const merged: T[] = []
  for (const item of items) {
    const id = getId(item)
    if (seen.has(id)) continue
    seen.add(id)
    merged.push(byId.get(id) ?? item)
  }
  const added = [...byId.entries()].filter(([id]) => !seen.has(id)).map(([, item]) => item)
  return prependNew ? [...added, ...merged] : [...merged, ...added]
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

export interface AppState extends ThemeSlice, Omit<W3Slice, 'reviewProposedPlan' | 'loadTurnDiff'>, ComposerQueueV45Extensions, MediaAssetsV47Extensions, BrowserCuaSlice, WorktreeGitHubSlice, AdeP0Slice, WorkbenchIdeExtensions, IdeWorkspaceSlice, GitSearchSlice, SessionEpochSlice, McpHooksSlice, AskCollabSlice, EnginesD61Slice, CodeIntelPulseSlice, VisualOverlaySlice, WorkspaceWorkbenchSlice, AccountsSecretsSlice {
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
  workspacePopoverRequestSeq: number

  // D18/D19 Centralized MCP Multiplexer & Skills state
  mcpServers: McpServerSummary[]
  mcpControllingId: McpServerId | null
  skillManifests: SkillManifestSummary[]
  skillBindings: SkillBindingSummary[]
  skillBindingsByBot: Record<string, SkillBindingSummary[]>
  skillUpdatingKey: string | null

  // D18 + P0-4 Multi-Tab Managed Terminal PTY + OSC 7501 state (collapsed by default)
  ptyDrawerOpen: boolean
  ptyTabs: PtyTabState[]
  activePtyTabId: PtySessionId | null
  ptySession: PtySessionSummary | null
  ptyChunks: string[]
  ptyTotalChunksReceived: number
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
  requestWorkspacePopoverOpen: () => void

  // D18/D19 Centralized MCP Multiplexer & Skills actions
  refreshMcpServers: (workspaceScopeId?: WorkspaceScopeId | null) => Promise<void>
  controlMcpServer: (serverId: McpServerId, action: McpServerControlAction) => Promise<McpServerSummary | null>
  refreshSkills: (
    workspaceScopeId?: WorkspaceScopeId | null,
    botId?: BotId | null,
    opts?: { preserveManifests?: boolean },
  ) => Promise<void>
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

  // D18 + P0-4 Multi-Tab Managed Terminal PTY + OSC 7501 actions
  setPtyDrawerOpen: (open: boolean) => void
  togglePtyDrawer: () => void
  attachPtySession: (pty: PtySessionSummary, initialLabel?: string | null) => Promise<PtySessionSummary | null>
  startPtySession: (dimensions?: PtyDimensions, initialLabel?: string | null) => Promise<PtySessionSummary | null>
  switchPtyTab: (ptySessionId: PtySessionId) => void
  closePtyTab: (ptySessionId: PtySessionId, force?: boolean) => Promise<boolean>
  writePtyInput: (data: string, lane?: PtyInputLane, targetPtyId?: PtySessionId) => Promise<boolean>
  resizePtySession: (dimensions: PtyDimensions, targetPtyId?: PtySessionId) => Promise<boolean>
  terminatePtySession: (force?: boolean, targetPtyId?: PtySessionId) => Promise<boolean>

  // D21 Upgrade Status & Restart Recovery actions
  refreshUpgradeStatus: () => Promise<UpgradeStatusSnapshot | null>
  refreshRecoveryCheckpoints: (includeTerminal?: boolean) => Promise<RecoveryQueueSnapshot | null>
  resolveRecoveryCheckpoint: (
    commandId: CommandId,
    actionId: ProtocolActionId,
    decision: RecoveryHumanDecision,
  ) => Promise<boolean>
  clearSessionInlineError: (sessionId: SessionId, onlyIfCode?: ErrorCode) => void

  setSessionSearch: (q: string) => void
  selectSession: (sessionId: SessionId) => Promise<void>
  detachSessionSubscription: (sessionId: SessionId) => Promise<boolean>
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
  pickAndBindWorkspace: (
    sessionId?: SessionId | null,
    opts?: { registerOnly?: boolean },
  ) => Promise<PickWorkspaceResult | null>
  applyHostBoundWorkspace: (scope: WorkspaceScope) => Promise<void>
  unbindWorkspace: (workspaceScopeId: WorkspaceScopeId) => Promise<boolean>
  sendMessage: (
    sessionId: SessionId,
    text?: string,
    mentions?: BotId[],
    opts?: { isolateComposer?: boolean; snapshot?: ComposerSendSnapshot },
  ) => Promise<boolean>
  cancelActiveTurn: (sessionId: SessionId) => Promise<boolean>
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
  createManualGroup: (args: { displayName: string; memberBotIds: BotId[]; policy: GroupPolicy }) => Promise<Group | null>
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

  refreshDebugLogStatus: () => Promise<void>
  setDebugLogging: (enabled: boolean) => Promise<void>
  exportDebugBundle: (
    workspaceScopeId?: WorkspaceScopeId | null,
  ) => Promise<{ archive_path: string; bytes: SafeU64; redacted: boolean } | null>
  clearDebugLogs: (workspaceScopeId?: WorkspaceScopeId | null) => Promise<SafeU64 | null>
  clearDebugBundleEmptyNotice: () => void

  pushToast: (t: Omit<Toast, 'id'>) => number
  dismissToast: (id: number) => void
  setToastHoverPaused: (id: number, paused: boolean) => void
  requestConfirm: (req: ConfirmReq) => void
  clearConfirm: (succeeded?: boolean) => void
}

let toastSeq = 1
let sessionLoadToken = 0
let transportSessionEpoch = 0
const DEFAULT_TOAST_DURATION_MS = 3500
const ERROR_TOAST_DURATION_MS = 4000
const PROBE_SETTLEMENT_WINDOW_MS = 15_000
let probeToastSettlementUntilMs = 0

interface ToastTimerEntry {
  normalTimer: ReturnType<typeof setTimeout> | null
  hardTimer: ReturnType<typeof setTimeout> | null
  remainingNormalMs: number
  normalStartedAt: number
  paused: boolean
}

const toastTimers = new Map<number, ToastTimerEntry>()

function clearToastTimers(id: number): void {
  const entry = toastTimers.get(id)
  if (!entry) return
  if (entry.normalTimer !== null) clearTimeout(entry.normalTimer)
  if (entry.hardTimer !== null) clearTimeout(entry.hardTimer)
  toastTimers.delete(id)
}

function clearAllToastTimers(): void {
  for (const entry of toastTimers.values()) {
    if (entry.normalTimer !== null) clearTimeout(entry.normalTimer)
    if (entry.hardTimer !== null) clearTimeout(entry.hardTimer)
  }
  toastTimers.clear()
}

function scheduleNormalToastTimer(id: number, entry: ToastTimerEntry, delayMs: number): void {
  if (entry.normalTimer !== null) {
    clearTimeout(entry.normalTimer)
    entry.normalTimer = null
  }
  const safeDelay = Math.max(0, delayMs)
  entry.remainingNormalMs = safeDelay
  entry.normalStartedAt = Date.now()
  entry.normalTimer = setTimeout(() => {
    const current = toastTimers.get(id)
    if (current) current.normalTimer = null
    // Dismiss immediately on normal timer fire (including when document.hidden === true).
    useAppStore.getState().dismissToast(id)
  }, safeDelay)
}

function formatEngineProbeToast(backends: readonly AgentBackendStatus[]): {
  text: string
  tone: ToastTone
  summary: EngineReadinessSummary
} {
  const summary = summarizeEngineReadiness(backends)
  if (summary.probing > 0) {
    return {
      tone: 'info',
      text: i18n.t('engines.probeScanningToast', {
        ready: summary.ready,
        total: summary.total,
        probing: summary.probing,
        actionNeeded: summary.actionNeeded,
      }),
      summary,
    }
  }
  return {
    tone: 'ok',
    text: i18n.t('engines.probeCompleteToast', {
      ready: summary.ready,
      total: summary.total,
      actionNeeded: summary.actionNeeded,
    }),
    summary,
  }
}

const ptyUtf8Encoder = new TextEncoder()

function splitUtf8ByMaxBytes(input: string, maxBytes: number): string[] {
  if (ptyUtf8Encoder.encode(input).byteLength <= maxBytes) return [input]
  const chunks: string[] = []
  let start = 0
  while (start < input.length) {
    let end = start
    let bytes = 0
    while (end < input.length) {
      const cp = input.codePointAt(end)!
      const charLen = cp > 0xffff ? 2 : 1
      const byteLen = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4
      if (bytes + byteLen > maxBytes && end > start) break
      bytes += byteLen
      end += charLen
    }
    chunks.push(input.slice(start, end))
    start = end
  }
  return chunks
}

function mirrorActivePtyTab(tabs: PtyTabState[], activeId: PtySessionId | null) {
  const active = (activeId ? tabs.find((t) => t.id === activeId) : null) ?? tabs[tabs.length - 1] ?? null
  return {
    ptyTabs: tabs,
    activePtyTabId: active?.id ?? null,
    ptySession: active?.session ?? null,
    ptyChunks: active?.chunks ?? [],
    ptyTotalChunksReceived: active?.totalChunksReceived ?? 0,
    ptyOscEvents: active?.oscEvents ?? [],
    ptyBackpressure: active?.backpressure ?? null,
    ptyExited: active?.exited ?? null,
  }
}

const subRegistry: SubscriptionRegistry = {
  global: [],
  sessionSub: null,
  draftSub: null,
  draftSubDraftId: null,
  browserSub: null,
  browserSubSessionId: null,
  ptySubs: new Map(),
}

async function cleanupSubscriptions(): Promise<void> {
  const handles: StreamSubscriptionHandle[] = [
    ...subRegistry.global,
    ...(subRegistry.sessionSub ? [subRegistry.sessionSub] : []),
    ...(subRegistry.draftSub ? [subRegistry.draftSub] : []),
    ...(subRegistry.browserSub ? [subRegistry.browserSub] : []),
    ...subRegistry.ptySubs.values(),
  ]
  subRegistry.global = []
  subRegistry.sessionSub = null
  subRegistry.draftSub = null
  subRegistry.draftSubDraftId = null
  subRegistry.browserSub = null
  subRegistry.browserSubSessionId = null
  subRegistry.ptySubs.clear()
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

  const browserCua = createBrowserCuaSlice(set, get, { subRef: subRegistry, pushErrorToast })
  const worktreeGitHub = createWorktreeGitHubSlice(set, get, { pushErrorToast })
  const adeP0 = createAdeP0Slice(set, get, { pushErrorToast })
  const { invalidateBrowserSurface, resetBrowserState, applyCuaGlobalSnapshot } = browserCua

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
    client.setConnectionStateHandler?.((supState) => {
      if (get().client !== client) return
      get().setConnectionSupervisorState(supState)
    })
    client.setRecoverySummaryHandler?.((summary) => {
      if (get().client !== client) return
      get().recordConnectionRecoverySummary(summary)
    })
    client.setResyncHandler(async (notice: ResyncNotice) => {
      if (get().client !== client) return
      // Invalidate any in-flight browser chunk reads & revoke previous Blob URL on resync/epoch change.
      invalidateBrowserSurface({ clearFrame: true, bumpOpenGen: true, bumpResetSeq: true })
      get().resetContextEpochState()
      get().dismissGroupTaskCloseGuard()
      get().resetAskCollabState()
      get().resetEnginesD61Transient()
      get().resetCodeIntelPulseTransient()
      get().resetVisualOverlayTransient()
      get().resetWorkspaceWorkbenchTransient()
      get().resetAccountsSecretsTransient()
      get().recordResyncRecoverySummary(notice)
      const activeSessionId = get().activeSessionId
      const [boundWsRes, sessRes, backendsRes, debugRes, cuaGlobalRes, chainsRes, botsRes, activeSessSnap] = await Promise.all([
        client.query({ op: 'list_bound_workspaces' }).catch(() => null),
        client.query({ op: 'list_sessions', search: null, limit: 100 }).catch(() => null),
        client.query({ op: 'list_backends', kind_filter: null }).catch(() => null),
        client.query({ op: 'debug_log_status' }).catch(() => null),
        client.query({ op: 'cua_global_snapshot' }).catch(() => null),
        client.query({ op: 'list_fallback_chains' }).catch(() => null),
        client.query({ op: 'list_bots' }).catch(() => null),
        activeSessionId
          ? loadFullSessionSnapshot(client, activeSessionId, {
              isStale: () => get().client !== client || get().activeSessionId !== activeSessionId,
              onHydrationErrors: (errs) => { if (get().client === client && get().activeSessionId === activeSessionId) get().setSessionHydrationErrors(activeSessionId, errs) },
            }).catch(() => null)
          : Promise.resolve(null),
      ])
      if (get().client !== client) return
      const clearLive = shouldResyncClearActiveSessionLiveTurns(notice, activeSessionId, activeSessSnap)
      if (shouldForceSessionTimelineReplay(notice, activeSessionId, activeSessSnap, get().activeRuns)) notice.forceReplayFromStart = true
      if (clearLive && activeSessionId) streamCoalescer.clear(activeSessionId)

      set((s) => {
        const nextSnapshots = { ...s.snapshots }
        const { liveTurns: nextLiveTurns, liveTurnsBySession: nextLiveTurnsBySession } = pruneLiveTurnsForResync(s.liveTurns, s.liveTurnsBySession, activeSessionId, clearLive)
        const nextSessions = sessRes && sessRes.op === 'session_list' ? sessRes.sessions : s.sessions
        const nextBots = botsRes && botsRes.op === 'bot_list' ? botsRes.bots : s.bots
        const nextChains = chainsRes && chainsRes.op === 'fallback_chain_list' ? chainsRes.chains : s.fallbackChains
        let nextCuaGlobal = s.cuaGlobalSnapshot
        let nextCua = s.cuaSnapshot
        let nextPlanVersions = s.planVersionById
        if (activeSessionId && activeSessSnap) {
          const mergedSnap = applyMonotonicSnapshotPlans(s.snapshots[activeSessionId], activeSessSnap, nextPlanVersions)
          nextSnapshots[activeSessionId] = mergedSnap.snapshot
          nextPlanVersions = mergedSnap.planVersionById
          if (activeSessSnap.active_cua !== undefined) nextCua = activeSessSnap.active_cua ?? nextCua
        }
        if (cuaGlobalRes && cuaGlobalRes.op === 'cua_global_snapshot') {
          nextCuaGlobal = cuaGlobalRes.snapshot
          const preferred = (activeSessionId ? cuaGlobalRes.snapshot.active_runs.find((r) => r.session_id === activeSessionId) : undefined) ?? cuaGlobalRes.snapshot.active_runs[0] ?? null
          nextCua = cuaGlobalRes.snapshot.active_run_count > 0 ? preferred : null
        }
        const nextOverrides = pruneInvalidOverrides(
          s.overrideBackendBySession, nextSessions, nextSnapshots, nextBots, s.groups, nextChains,
        )
        return {
          daemonInstanceEpoch: notice.daemonInstanceEpoch ?? client.getDaemonInstanceEpoch(),
          boundWorkspaces:
            boundWsRes && boundWsRes.op === 'bound_workspaces'
              ? dedupeBoundWorkspaces(boundWsRes.workspaces)
              : s.boundWorkspaces,
          boundWorkspacesLoaded: boundWsRes && boundWsRes.op === 'bound_workspaces' ? true : s.boundWorkspacesLoaded,
          sessions: nextSessions,
          bots: nextBots,
          fallbackChains: nextChains,
          overrideBackendBySession: nextOverrides,
          backends: backendsRes && backendsRes.op === 'backend_list' ? backendsRes.backends : s.backends,
          debugLogStatus: debugRes && debugRes.op === 'debug_log_status' ? debugRes.status : s.debugLogStatus,
          snapshots: nextSnapshots,
          planVersionById: nextPlanVersions,
          liveTurns: nextLiveTurns,
          liveTurnsBySession: nextLiveTurnsBySession,
          cuaGlobalSnapshot: nextCuaGlobal,
          cuaSnapshot: nextCua,
        }
      })
      if (activeSessionId && get().client === client) {
        if (activeSessSnap && clearLive) get().reconcileSessionQueueAfterSnapshot(activeSessionId, activeSessSnap, { autoDrain: true, recordInitialHeadSeq: true })
        void get().refreshAskWizards(activeSessionId, true)
        void get().refreshQuestionBubbles(activeSessionId, false)
      }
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

    bindDesktopClientEventHandlers(client, () => get())
  }

  const streamCoalescer = createStreamDeltaCoalescer((batches) => {
    set((s) => {
      let nextBySess = s.liveTurnsBySession
      let nextLive = s.liveTurns
      for (const b of batches) {
        const cur = nextBySess[b.sessionId]?.[b.turnId] ?? (nextLive[b.sessionId]?.turn_id === b.turnId ? nextLive[b.sessionId] : undefined)
        if (!cur || b.attemptEpoch < cur.attempt_epoch) continue
        const updated: LiveTurnState = {
          ...cur,
          attempt_epoch: b.attemptEpoch,
          last_seq: b.lastSeq,
          text: (b.resetText ? '' : cur.text) + b.textDelta,
          reasoning: cur.reasoning + b.reasoningDelta,
          reasoning_elapsed_ms: b.reasoningElapsedMs ?? cur.reasoning_elapsed_ms,
          live_tok_per_sec: b.liveTokPerSec ?? cur.live_tok_per_sec,
          ttft_ms: get().resolveLiveTurnTtft(cur, b),
        }
        if (nextBySess === s.liveTurnsBySession) nextBySess = { ...s.liveTurnsBySession }
        nextBySess[b.sessionId] = { ...(nextBySess[b.sessionId] ?? {}), [b.turnId]: updated }
        if (nextLive === s.liveTurns) nextLive = { ...s.liveTurns }
        nextLive[b.sessionId] = nextLive[b.sessionId]?.turn_id === b.turnId ? updated : (projectPrimaryLiveTurn(nextBySess[b.sessionId]) ?? updated)
      }
      return nextLive === s.liveTurns ? s : { liveTurns: nextLive, liveTurnsBySession: nextBySess }
    })
  })

  const initialClient = createHexClient()
  bindClientHandlers(initialClient)

  return {
    ...themeSlice(
      (partial) => set(partial),
      () => get().themePref,
    ),
    ...(createW3Slice(
      (partial) => set(partial),
      () => get(),
    ) as Omit<W3Slice, 'loadTurnDiff'> & WorkbenchIdeExtensions & ComposerQueueV45Extensions & MediaAssetsV47Extensions),
    ...browserCua.slice,
    ...worktreeGitHub,
    ...adeP0,
    ...createIdeWorkspaceSlice((partial) => set(partial), () => get()),
    ...createGitSearchSlice((partial) => set(partial), () => get()),
    ...createSessionEpochSlice((partial) => set(partial), () => get()),
    ...createMcpHooksSlice((partial) => set(partial), () => get()),
    ...createAskCollabSlice((partial) => set(partial), () => get()),
    ...createEnginesD61Slice((partial) => set(partial), () => get()),
    ...createCodeIntelPulseSlice((partial) => set(partial), () => get()),
    ...createVisualOverlaySlice((partial) => set(partial), () => get()),
    ...createWorkspaceWorkbenchSlice((partial) => set(partial), () => get()),
    ...createAccountsSecretsSlice((partial) => set(partial), () => get()),

    client: initialClient,
    connected: false,
    connectionError: null,
    bootstrapping: false,
    daemonInstanceEpoch: null,
    hostAlert: null,

    activeView: 'chat',
    sidebarWidth: SIDEBAR_DEFAULT_WIDTH,
    sidebarCollapsed: readPersistedSidebarCollapsed(),
    sidecarOpen: false,
    sidecarWidth: SIDECAR_DEFAULT_WIDTH,
    sidecarFullWidth: false,
    focusMode: false,
    commandPaletteOpen: false,
    settingsOpen: false,
    composerFocusSeq: 0,
    workspacePopoverRequestSeq: 0,

    mcpServers: [],
    mcpControllingId: null,
    skillManifests: [],
    skillBindings: [],
    skillBindingsByBot: {},
    skillUpdatingKey: null,

    ptyDrawerOpen: false,
    ptyTabs: [],
    activePtyTabId: null,
    ptySession: null,
    ptyChunks: [],
    ptyTotalChunksReceived: 0,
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
  snapshots: {},
  liveTurns: {},
  sessionErrors: {},
  draftsBySession: initialClient.mode === 'demo' ? readPersistedDrafts() : {},
  stashedDraftBySession: initialClient.mode === 'demo' ? readPersistedStashedDrafts() : {},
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
      transportSessionEpoch += 1
      clearAllToastTimers()
      probeToastSettlementUntilMs = 0
      resetBrowserState()
      get().resetContextEpochState()
      await cleanupSubscriptions()
      const prevClient = get().client
      prevClient.setResyncHandler(null)
      prevClient.setConnectionStateHandler?.(null)
      prevClient.setRecoverySummaryHandler?.(null)
      prevClient.setHostErrorHandler(null)
      prevClient.setHostCommandAckHandler(null)
      prevClient.setWorkspaceBoundHandler(null)
      unbindDesktopClientEventHandlers(prevClient)
      get().clearInFlightSessionRefreshes()
      get().resetComposerQueueTransient()
      get().resetWorkbenchTransient()
      get().revokeAllMediaUrls()
      await get().unsubscribeGroupTasks()
      get().resetGroupTasksTransient()
      get().resetHistorySearchTransient()
      get().resetSessionDeepOpsTransient()
      get().resetWorkspacePolicyTransient()
      get().resetUpgradeOpsTransient()
      get().resetSettingsOpsTransient()
      get().resetSlashCommandsTransient()
      await get().resetVoiceTransient()
      await get().resetHiringTransient()
      await get().resetActiveRunsTransient()
      get().resetArtifactsTransient()
      get().resetAdeP0Transient()
      get().resetEnginesD61State()
      get().resetCodeIntelPulseState()
      get().resetVisualOverlayState()
      get().resetWorkspaceWorkbenchState()
      get().resetAccountsSecretsState()
      await prevClient.dispose().catch(() => {})
      bindClientHandlers(client)
      sessionLoadToken += 1
      set({
        client,
        connected: false,
        connectionError: null,
        daemonInstanceEpoch: null,
        hostAlert: null,
        appSettingsLoaded: false,
        activeMediaBatchId: null,
        queuedMessagesBySession: {},
        includeArchivedSessions: false,
        systemPermissions: [],
        shellPathStatus: null,
        resolvingToolApprovalId: null,
        boundWorkspaces: [],
        boundWorkspacesLoaded: false,
        pickingWorkspace: false,
        unbindingWorkspaceId: null,
        sessions: [],
        activeSessionId: null,
        snapshots: {},
        liveTurns: {},
        liveTurnsBySession: {},
        queuePausedReasonBySession: {},
        sessionErrors: {},
        draftsBySession: client.mode === 'demo' ? readPersistedDrafts() : {},
        stashedDraftBySession: client.mode === 'demo' ? readPersistedStashedDrafts() : {},
        pastedSnippetsBySession: {},
        attachmentsBySession: {},
        overrideBackendBySession: {},
        bots: [],
        groups: [],
        fallbackChains: [],
        memories: [],
        backends: [],
        probingBackends: false,
        toasts: [],
        usageReport: null,
        lastBackendModelUsageReport: null,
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
        gitRemoteByScope: {},
        gitRemoteLoadedByScope: {},
        githubHeadShaByScope: {},
        githubSummaryByScope: {},
        githubLoading: false,
        githubPrWatchByKey: {},
        githubWatchPendingByKey: {},
        githubFailedCheckLogsByRunId: {},
        githubCheckLogLoadingByRunId: {},
        githubCheckLogErrorByRunId: {},
        githubCreatingPrByWorktree: {},
        pendingHookPlan: null,
        lastHookOutcome: null,
        mcpServers: [],
        mcpControllingId: null,
        skillManifests: [],
        skillBindings: [],
        skillBindingsByBot: {},
        skillUpdatingKey: null,
        ptyDrawerOpen: false,
        ptyTabs: [],
        activePtyTabId: null,
        ptySession: null,
        ptyChunks: [],
        ptyTotalChunksReceived: 0,
        ptyOscEvents: [],
        ptyBackpressure: null,
        ptyExited: null,
        upgradeStatus: null,
        recoveryQueue: null,
        resolvingCheckpointKey: null,
        nativePromptPendingCount: 0,
        rejectedAttachmentsBySession: {},
        splitLayout: '1x1',
        splitPaneSessionIds: [],
        focusedPaneIndex: 0,
      })
    },

    bootstrap: async () => {
      const { client } = get()
      const epoch = transportSessionEpoch
      bindClientHandlers(client)
      set({ bootstrapping: true, connectionError: null })
      try {
        await cleanupSubscriptions()
        // Attach host listeners (hex://server-frame & hex://workspace-bound) before subscribing.
        await client.ensureListenerReady?.()
        // Connection readiness probe strictly via protocol_info (no undefined events).
        const protoRes = await client.query({ op: 'protocol_info' })
        const daemonEpoch = protoRes.op === 'protocol_info' ? protoRes.info.daemon_instance_epoch : null

        let firstHydrateErr: ProtocolError | null = null
        const catchBootstrapNonFatal = (err: unknown): null => {
          if (!firstHydrateErr) firstHydrateErr = normalizeProtocolError(err)
          return null
        }

        // Subscribe global streams with monotonic never-reused subscriptionIds allocated by transport.
        // W1W-RECHECK Defect 3: subscribe to `cua_global_status` (NOT single-run `cua_status`, which
        // emits NotFound when idle and can drop future active CUA runs).
        const [usageSub, backendSub, cuaSub] = await Promise.all([
          client
            .subscribe(
              { kind: 'usage_micro_card' },
              {
                onEvent: (payload) => {
                  if (payload.channel === 'usage_micro_card') {
                    set({ usageMicroCard: payload.tick })
                  }
                },
              },
              { sinceSeq: null },
            )
            .catch(catchBootstrapNonFatal),
          client
            .subscribe(
              { kind: 'backend_status' },
              {
                onEvent: (payload) => {
                  if (transportSessionEpoch !== epoch || get().client !== client) return
                  if (payload.channel === 'backend_updated') {
                    let updatedBackends: AgentBackendStatus[] = []
                    set((s) => {
                      const idx = s.backends.findIndex((b) => b.backend_id === payload.backend.backend_id)
                      const next = [...s.backends]
                      if (idx >= 0) next[idx] = payload.backend
                      else next.push(payload.backend)
                      updatedBackends = next
                      return { backends: next }
                    })
                    if (probeToastSettlementUntilMs > 0) {
                      const hasLiveProbeToast = get().toasts.some(
                        (t) => t.replaceKey === 'engines:probe-complete',
                      )
                      if (hasLiveProbeToast && Date.now() <= probeToastSettlementUntilMs) {
                        const { text, tone, summary } = formatEngineProbeToast(updatedBackends)
                        if (summary.probing === 0) {
                          probeToastSettlementUntilMs = 0
                        }
                        get().pushToast({
                          tone,
                          text,
                          replaceKey: 'engines:probe-complete',
                        })
                      } else {
                        probeToastSettlementUntilMs = 0
                      }
                    }
                  }
                },
              },
              { sinceSeq: null },
            )
            .catch(catchBootstrapNonFatal),
          client
            .subscribe(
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
            )
            .catch(catchBootstrapNonFatal),
        ])
        subRegistry.global = [usageSub, backendSub, cuaSub].filter(
          (sub): sub is StreamSubscriptionHandle => sub !== null,
        )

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
          client
            .subscribe(
              { kind: 'app_update' },
              {
                onEvent: (payload) => {
                  if (payload.channel === 'app_update_progress') {
                    get().onAppUpdateProgressEvent(payload.event)
                  }
                },
              },
              { sinceSeq: null },
            )
            .catch(() => null),
          client
            .subscribe(
              { kind: 'active_runs' },
              {
                onEvent: (payload) => {
                  if (payload.channel === 'active_runs_changed') {
                    get().applyActiveRunsChanged(payload.runs, payload.snapshot_at_ms)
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
          client.query({ op: 'list_sessions', search: null, limit: 100 }).catch(catchBootstrapNonFatal),
          client.query({ op: 'list_bots' }).catch(catchBootstrapNonFatal),
          client.query({ op: 'list_groups' }).catch(catchBootstrapNonFatal),
          client.query({ op: 'list_fallback_chains' }).catch(catchBootstrapNonFatal),
          client.query({ op: 'list_backends', kind_filter: null }).catch(catchBootstrapNonFatal),
          client.query({ op: 'query_memories', scope: null, search: null, include_tombstoned: false }).catch(() => null),
          client
            .query({
              op: 'get_usage_report',
              window: get().usageWindow,
              dimension: get().usageDimension,
            })
            .catch(catchBootstrapNonFatal),
          client.query({ op: 'cua_global_snapshot' }).catch(() => null),
          client.query({ op: 'debug_log_status' }).catch(() => null),
          client.query({ op: 'list_mcp_servers', workspace_scope_id: null }).catch(() => null),
          client.query({ op: 'list_skills', workspace_scope_id: null, bot_id: null }).catch(() => null),
          client.query({ op: 'get_upgrade_status' }).catch(() => null),
          client.query({ op: 'list_recovery_checkpoints', include_terminal: false }).catch(() => null),
        ])

        const boundWorkspacesLoaded = Boolean(boundWsRes?.op === 'bound_workspaces')
        const boundWorkspaces =
          boundWsRes?.op === 'bound_workspaces' ? dedupeBoundWorkspaces(boundWsRes.workspaces) : []
        const sessionsLoaded = Boolean(sessRes?.op === 'session_list')
        const sessions = sessRes?.op === 'session_list' ? sessRes.sessions : []
        const bots = botsRes?.op === 'bot_list' ? botsRes.bots : []
        const groups = groupsRes?.op === 'group_list' ? groupsRes.groups : []
        const fallbackChains = chainsRes?.op === 'fallback_chain_list' ? chainsRes.chains : []
        const backends = backendsRes?.op === 'backend_list' ? backendsRes.backends : []
        const memories = memRes?.op === 'memory_list' ? memRes.entries : []
        const usageReport = usageRes?.op === 'usage_report' ? usageRes.report : null
        const debugLogStatus = debugRes?.op === 'debug_log_status' ? debugRes.status : null
        const mcpServers = mcpRes?.op === 'mcp_server_list' ? mcpRes.servers : []
        const skillManifests = skillsRes?.op === 'skill_catalog' ? skillsRes.manifests : []
        const skillBindings = skillsRes?.op === 'skill_catalog' ? skillsRes.bindings : []
        const skillBindingsByBot: Record<string, SkillBindingSummary[]> = {}
        for (const binding of skillBindings) {
          if (binding.target.kind === 'bot') {
            ;(skillBindingsByBot[binding.target.bot_id] ??= []).push(binding)
          }
        }
        const upgradeStatus = upgradeRes?.op === 'upgrade_status' ? upgradeRes.status : null
        const recoveryQueue = recoveryRes?.op === 'recovery_checkpoint_list' ? recoveryRes.queue : null
        const cuaGlobalSnapshot = cuaGlobalRes?.op === 'cua_global_snapshot' ? cuaGlobalRes.snapshot : null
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
          skillBindingsByBot,
          upgradeStatus,
          recoveryQueue,
          selectedBotId: bots[0]?.bot_id ?? null,
          selectedGroupId: null,
        })

        if (firstHydrateErr && get().client === client) {
          pushErrorToast(firstHydrateErr)
        }

        void get().refreshW3Core()
        void get().refreshActiveRuns()
        get().cacheBackendModelUsageReport(usageReport, get().usageDimension)
        void get().hydratePostRestartResume()

        const initialSessionId = resolveBootstrapSessionId(sessions)
        if (initialSessionId) {
          await get().selectSession(initialSessionId)
        } else if (sessionsLoaded) {
          const preferredBot = pickPreferredDefaultBot(bots, fallbackChains, backends)
          const defaultTarget: SessionTarget = preferredBot
            ? { kind: 'direct_bot', bot_id: preferredBot.bot_id }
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
      transportSessionEpoch += 1
      streamCoalescer.dispose(); clearSessionScrollAnchors()
      clearAllToastTimers()
      probeToastSettlementUntilMs = 0
      resetBrowserState()
      get().resetContextEpochState()
      await cleanupSubscriptions()
      const client = get().client
      client.setResyncHandler(null)
      client.setConnectionStateHandler?.(null)
      client.setRecoverySummaryHandler?.(null)
      client.setHostErrorHandler(null)
      client.setHostCommandAckHandler(null)
      client.setWorkspaceBoundHandler(null)
      unbindDesktopClientEventHandlers(client)
      get().clearInFlightSessionRefreshes()
      get().resetComposerQueueTransient()
      get().resetWorkbenchTransient()
      get().revokeAllMediaUrls()
      await get().resetVoiceTransient()
      await get().resetHiringTransient()
      await get().resetActiveRunsTransient()
      get().resetArtifactsTransient()
      get().resetAdeP0Transient()
      get().resetGroupTasksTransient()
      get().resetMcpHooksState()
      get().resetAskCollabState()
      get().resetEnginesD61State()
      get().resetCodeIntelPulseState()
      get().resetVisualOverlayState()
      get().resetWorkspaceWorkbenchState()
      get().resetAccountsSecretsState()
      await client.dispose().catch(() => {})
    },

    clearHostAlert: () => set({ hostAlert: null }),

  setActiveView: (activeView) => {
    void abortActiveDictationControl()
    set((s) => ({
      activeView,
      toasts: s.toasts.filter((x) => {
        if (x.tone === 'err') {
          clearToastTimers(x.id)
          return false
        }
        return true
      }),
    }))
    // Frozen R5 contract: clear notification sessionId to null when leaving session view; restore when returning.
    if (activeView !== 'chat') inlineArtifactPool.hibernateAll()
    else if (needsActiveRunningTurnRehydration(get())) void get().selectSession(get().activeSessionId!)
    void get().syncNotificationContext(activeView === 'chat' ? get().activeSessionId : null)
  },
  setSidebarWidth: (sidebarWidth) => set({ sidebarWidth }),
  toggleSidebar: () => set((s) => ({ sidebarCollapsed: persistSidebarCollapsed(!s.sidebarCollapsed) })),
  setSidebarCollapsed: (sidebarCollapsed) => set({ sidebarCollapsed: persistSidebarCollapsed(sidebarCollapsed) }),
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

  refreshSkills: async (workspaceScopeId = null, botId = null, opts) => {
    try {
      const res = await get().client.query({
        op: 'list_skills',
        workspace_scope_id: workspaceScopeId,
        bot_id: botId,
      })
      if (res.op === 'skill_catalog') {
        if (botId == null) {
          set({ skillManifests: res.manifests })
        } else {
          set((s) => {
            const nextManifests = opts?.preserveManifests ? s.skillManifests : res.manifests
            const wsNames = new Set(
              [...s.skillManifests, ...res.manifests]
                .filter((m) => m.scope.kind === 'workspace')
                .map((m) => m.name),
            )
            const prevBot = s.skillBindingsByBot[botId] ?? []
            const mergedBindings =
              workspaceScopeId == null
                ? [
                    ...prevBot.filter(
                      (b) =>
                        wsNames.has(b.skill_name) &&
                        !res.bindings.some((inc) => inc.skill_name === b.skill_name),
                    ),
                    ...res.bindings,
                  ]
                : res.bindings
            return {
              ...(opts?.preserveManifests ? {} : { skillManifests: nextManifests }),
              skillBindings: mergedBindings,
              skillBindingsByBot: { ...s.skillBindingsByBot, [botId]: mergedBindings },
            }
          })
        }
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
          const isSame = (b: SkillBindingSummary) =>
            b.target.kind === 'bot' && b.target.bot_id === botId && b.skill_name === skillName
          const prevBot =
            s.skillBindingsByBot[botId] ??
            s.skillBindings.filter((b) => b.target.kind === 'bot' && b.target.bot_id === botId)
          return {
            skillUpdatingKey: null,
            skillBindings: [...s.skillBindings.filter((b) => !isSame(b)), res.binding],
            skillBindingsByBot: { ...s.skillBindingsByBot, [botId]: [...prevBot.filter((b) => !isSame(b)), res.binding] },
          }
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
          const isSame = (b: SkillBindingSummary) =>
            b.target.kind === 'bot' && b.target.bot_id === botId && b.skill_name === skillName
          const prevBot =
            s.skillBindingsByBot[botId] ??
            s.skillBindings.filter((b) => b.target.kind === 'bot' && b.target.bot_id === botId)
          return {
            skillUpdatingKey: null,
            skillBindings: [...s.skillBindings.filter((b) => !isSame(b)), res.binding],
            skillBindingsByBot: { ...s.skillBindingsByBot, [botId]: [...prevBot.filter((b) => !isSame(b)), res.binding] },
          }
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

  setPtyDrawerOpen: (ptyDrawerOpen) => set((s) => ({ ptyDrawerOpen, ...(!ptyDrawerOpen ? mirrorActivePtyTab(s.ptyTabs.map((t) => (t.session.state !== 'running' && t.chunks.length > 80 ? { ...t, chunks: t.chunks.slice(-80) } : t)), s.activePtyTabId) : {}) })),
  togglePtyDrawer: () => set((s) => ({ ptyDrawerOpen: !s.ptyDrawerOpen, ...(s.ptyDrawerOpen ? mirrorActivePtyTab(s.ptyTabs.map((t) => (t.session.state !== 'running' && t.chunks.length > 80 ? { ...t, chunks: t.chunks.slice(-80) } : t)), s.activePtyTabId) : {}) })),

  attachPtySession: async (pty, initialLabel = null) => {
    const client = get().client
    const prevSub = subRegistry.ptySubs.get(pty.pty_session_id)
    if (prevSub) { subRegistry.ptySubs.delete(pty.pty_session_id); await prevSub.unsubscribe().catch(() => {}) }
    const pendingEvents: StreamPayload[] = []
    let committed = false
    const applyPtyEvent = (payload: StreamPayload) => {
      if (get().client !== client || payload.channel !== 'pty_output') return
      const ev = payload.event
      const targetId = ev.kind === 'osc7501' ? ev.event.pty_session_id : ev.pty_session_id
      if (targetId !== pty.pty_session_id) return
      set((s) => {
        const idx = s.ptyTabs.findIndex((t) => t.id === targetId)
        if (idx === -1) return s
        const tab = s.ptyTabs[idx]
        let updated: PtyTabState = tab
        if (ev.kind === 'output_chunk') {
          updated = { ...tab, chunks: [...tab.chunks.slice(-400), ev.data], totalChunksReceived: tab.totalChunksReceived + 1, backpressure: ev.backpressure ?? tab.backpressure }
        } else if (ev.kind === 'osc7501') {
          if (tab.session.state !== 'running') return s
          updated = { ...tab, oscEvents: [...tab.oscEvents.slice(-50), ev.event], backpressure: ev.event.truncated ? (tab.backpressure ?? { dropped_bytes: 0, truncated: true, coalesced_chunks: 1 }) : tab.backpressure }
        } else if (ev.kind === 'exited') {
          const hasNumericExit = ev.exit_code != null
          updated = { ...tab, session: { ...tab.session, state: hasNumericExit ? 'exited' : 'terminated' }, exited: { exit_code: ev.exit_code ?? null, cleanup: ev.cleanup }, oscEvents: hasNumericExit ? tab.oscEvents : [] }
        }
        const nextTabs = s.ptyTabs.slice()
        nextTabs[idx] = updated
        return mirrorActivePtyTab(nextTabs, s.activePtyTabId)
      })
    }
    let sub: StreamSubscriptionHandle
    try {
      sub = await client.subscribe(
        { kind: 'pty_output', pty_session_id: pty.pty_session_id },
        { onEvent: (payload) => { if (committed) applyPtyEvent(payload); else pendingEvents.push(payload) }, onError: (err) => { if (get().client === client) pushErrorToast(normalizeProtocolError(err)) } },
        { sinceSeq: null },
      )
    } catch (err) {
      if (get().client === client) {
        pushErrorToast(normalizeProtocolError(err))
        if (pty.state === 'running') void client.command({ op: 'terminate_pty_session', pty_session_id: pty.pty_session_id, force: true }).catch(() => {})
      }
      return null
    }
    if (get().client !== client) { await sub.unsubscribe().catch(() => {}); return null }
    const newTab: PtyTabState = { id: pty.pty_session_id, title: pty.title?.trim() || initialLabel?.trim() || `${i18n.t('pty.tabLabel')} ${get().ptyTabs.length + 1}`, session: pty, chunks: [], totalChunksReceived: 0, oscEvents: [], backpressure: null, exited: null }
    set((s) => ({ ptyDrawerOpen: true, ...mirrorActivePtyTab([...s.ptyTabs.filter((t) => t.id !== pty.pty_session_id), newTab], pty.pty_session_id) }))
    subRegistry.ptySubs.set(pty.pty_session_id, sub)
    committed = true
    for (const ev of pendingEvents) applyPtyEvent(ev)
    return pty
  },

  startPtySession: async (dimensions = { cols: 100, rows: 24 }, initialLabel = null) => {
    const state = get()
    const client = state.client
    const activeSnap = state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined
    const wsId = activeSnap && activeSnap.summary.workspace.kind !== 'unbound' ? activeSnap.summary.workspace.scope_id : null
    try {
      const res = await client.command({ op: 'start_pty_session', session_id: state.activeSessionId, workspace_scope_id: wsId, dimensions, initial_label: initialLabel })
      if (get().client !== client || res.op !== 'pty_session_started') return null
      return await get().attachPtySession(res.pty, initialLabel)
    } catch (err) {
      if (get().client === client) pushErrorToast(normalizeProtocolError(err))
      return null
    }
  },

  switchPtyTab: (ptySessionId) => {
    set((s) => {
      if (!s.ptyTabs.some((t) => t.id === ptySessionId)) return s
      return mirrorActivePtyTab(s.ptyTabs, ptySessionId)
    })
  },

  closePtyTab: async (ptySessionId, force = false) => {
    const tab = get().ptyTabs.find((t) => t.id === ptySessionId)
    if (!tab) return false
    if (tab.session.state === 'running') {
      await get().terminatePtySession(force, ptySessionId)
    } else {
      const sub = subRegistry.ptySubs.get(ptySessionId)
      if (sub) {
        subRegistry.ptySubs.delete(ptySessionId)
        await sub.unsubscribe().catch(() => {})
      }
    }
    set((s) => {
      const nextTabs = s.ptyTabs.filter((t) => t.id !== ptySessionId)
      const nextActive = s.activePtyTabId === ptySessionId ? (nextTabs[nextTabs.length - 1]?.id ?? null) : s.activePtyTabId
      return mirrorActivePtyTab(nextTabs, nextActive)
    })
    return true
  },

  writePtyInput: async (data, lane = 'standard', targetPtyId) => {
    const state = get()
    const targetTab = targetPtyId
      ? state.ptyTabs.find((t) => t.id === targetPtyId)
      : (state.activePtyTabId ? state.ptyTabs.find((t) => t.id === state.activePtyTabId) : null)
    const pty = targetTab?.session ?? state.ptySession
    if (!pty) return false
    if (pty.state === 'running' && /\r|\n/.test(data)) {
      set((s) => {
        const nextTabs = s.ptyTabs.map((t) => (t.id === pty.pty_session_id ? { ...t, oscEvents: [] } : t))
        return nextTabs.length > 0 ? mirrorActivePtyTab(nextTabs, s.activePtyTabId) : { ptyOscEvents: [] }
      })
    }
    try {
      const slices = splitUtf8ByMaxBytes(data, MAX_PTY_INPUT_BYTES)
      for (const slice of slices) {
        const res = await get().client.command({
          op: 'write_pty_input',
          pty_session_id: pty.pty_session_id,
          data: slice,
          lane,
        })
        if (res.op !== 'pty_input_accepted') return false
      }
      return true
    } catch (err) {
      pushErrorToast(normalizeProtocolError(err))
      return false
    }
  },

  resizePtySession: async (dimensions, targetPtyId) => {
    const state = get()
    const targetTab = targetPtyId
      ? state.ptyTabs.find((t) => t.id === targetPtyId)
      : (state.activePtyTabId ? state.ptyTabs.find((t) => t.id === state.activePtyTabId) : null)
    const pty = targetTab?.session ?? state.ptySession
    if (!pty) return false
    try {
      const res = await get().client.command({
        op: 'resize_pty_session',
        pty_session_id: pty.pty_session_id,
        dimensions,
      })
      if (res.op === 'pty_session_resized') {
        set((s) => {
          const nextTabs = s.ptyTabs.map((t) =>
            t.id === pty.pty_session_id ? { ...t, session: { ...t.session, dimensions: res.dimensions } } : t,
          )
          return nextTabs.length > 0
            ? mirrorActivePtyTab(nextTabs, s.activePtyTabId)
            : { ptySession: s.ptySession ? { ...s.ptySession, dimensions: res.dimensions } : null }
        })
        return true
      }
      return false
    } catch (err) {
      pushErrorToast(normalizeProtocolError(err))
      return false
    }
  },

  terminatePtySession: async (force = false, targetPtyId) => {
    const state = get()
    const targetTab = targetPtyId
      ? state.ptyTabs.find((t) => t.id === targetPtyId)
      : (state.activePtyTabId ? state.ptyTabs.find((t) => t.id === state.activePtyTabId) : null)
    const pty = targetTab?.session ?? state.ptySession
    if (!pty) return false
    try {
      const res = await get().client.command({
        op: 'terminate_pty_session',
        pty_session_id: pty.pty_session_id,
        force,
      })
      const sub = subRegistry.ptySubs.get(pty.pty_session_id)
      if (sub) {
        subRegistry.ptySubs.delete(pty.pty_session_id)
        await sub.unsubscribe().catch(() => {})
      }
      if (res.op === 'pty_session_terminated') {
        set((s) => {
          const nextTabs = s.ptyTabs.map((t) =>
            t.id === pty.pty_session_id
              ? {
                  ...t,
                  session: { ...t.session, state: 'terminated' as const },
                  exited: { exit_code: null, cleanup: res.cleanup },
                  oscEvents: [],
                }
              : t,
          )
          return nextTabs.length > 0
            ? mirrorActivePtyTab(nextTabs, s.activePtyTabId)
            : {
                ptySession: s.ptySession ? { ...s.ptySession, state: 'terminated' } : null,
                ptyExited: { exit_code: null, cleanup: res.cleanup },
                ptyOscEvents: [],
              }
        })
        return true
      }
      return false
    } catch (err) {
      pushErrorToast(normalizeProtocolError(err))
      return false
    }
  },

  refreshUpgradeStatus: async () => {
    try {
      const res = await get().client.query({ op: 'get_upgrade_status' })
      if (res.op === 'upgrade_status') {
        set({ upgradeStatus: res.status })
        get().syncUpgradeStageFromStatus(res.status)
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

  clearSessionInlineError: (sessionId, onlyIfCode) =>
    set((s) => {
      const cur = s.sessionErrors[sessionId]
      if (!cur) return s
      if (onlyIfCode && cur.error.code !== onlyIfCode) return s
      return { sessionErrors: clearSessionError(s.sessionErrors, sessionId) }
    }),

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
          void get().refreshNeedsYou(null); void get().refreshRecoveryCheckpoints(false)
          return false
        }
        const status = await state.resolveNeedsYou(
          entry,
          { kind: 'confirm_recovery', decision, new_command_id: null },
          null,
        )
        set({ resolvingCheckpointKey: null })
        if (status === 'resolved') {
          const resolvedSessionId =
            entry.detail.kind === 'recovery_checkpoint' ? entry.detail.entry.session_id : null
          if (resolvedSessionId) {
            get().clearSessionInlineError(resolvedSessionId, 'unknown_side_effect_in_flight')
            void get().refreshSessionSnapshot(resolvedSessionId)
          }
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
        const resolvedSessionId =
          res.entry.session_id ??
          state.recoveryQueue?.entries.find(
            (e) => e.command_id === commandId && e.action_id === actionId,
          )?.session_id ??
          null
        if (resolvedSessionId) {
          get().clearSessionInlineError(resolvedSessionId, 'unknown_side_effect_in_flight')
          void get().refreshSessionSnapshot(resolvedSessionId)
        }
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
      if (['conflict', 'not_found', 'stale_attempt_epoch', 'unauthorized'].includes(error.code)) {
        void get().refreshRecoveryCheckpoints(false); void get().refreshNeedsYou(null)
      }
      return false
    }
  },

  setSessionSearch: (sessionSearch) => set({ sessionSearch }),

  detachSessionSubscription: async (sessionId) => {
    const cur = subRegistry.sessionSub
    if (!cur || cur.topic.kind !== 'session_timeline' || cur.topic.session_id !== sessionId) return false
    subRegistry.sessionSub = null
    await cur.unsubscribe().catch(() => {})
    return true
  },

  selectSession: async (sessionId) => {
    const prevSessionId = get().activeSessionId
    if (prevSessionId && prevSessionId !== sessionId) void get().flushPendingDraftSave(prevSessionId)
    if (prevSessionId !== sessionId) {
      if (prevSessionId) inlineArtifactPool.releaseSession(prevSessionId)
      streamCoalescer.flush(prevSessionId ?? undefined); streamCoalescer.clear(prevSessionId ?? undefined)
      get().onVoiceSessionChange(sessionId)
      get().onManagedProcSessionChanged(sessionId)
    }
    const token = ++sessionLoadToken
    set((s) => {
      const loadingPatch = s.snapshots[sessionId] ? { loadingSessionId: null } : { loadingSessionId: sessionId }
      if (!prevSessionId || prevSessionId === sessionId || (!s.liveTurns[prevSessionId] && !s.liveTurnsBySession[prevSessionId])) {
        return { activeSessionId: sessionId, ...loadingPatch }
      }
      const nextLive = { ...s.liveTurns }
      const nextBySess = { ...s.liveTurnsBySession }
      delete nextLive[prevSessionId]
      delete nextBySess[prevSessionId]
      return { activeSessionId: sessionId, ...loadingPatch, liveTurns: nextLive, liveTurnsBySession: nextBySess }
    })
    if (get().activeView === 'chat') {
      void get().syncNotificationContext(sessionId)
    }
    const { client } = get()
    const epoch = transportSessionEpoch

    // Unsubscribe previous session timeline before binding new one.
    if (subRegistry.sessionSub) {
      const prev = subRegistry.sessionSub
      subRegistry.sessionSub = null
      await prev.unsubscribe().catch(() => {})
    }

    const isLoadStale = () => token !== sessionLoadToken || transportSessionEpoch !== epoch || get().client !== client || get().activeSessionId !== sessionId
    const commitSelectedSnap = (nextSnap: CanonicalSessionSnapshot) => set((s) => {
      const mergedSnap = applyMonotonicSnapshotPlans(s.snapshots[sessionId], nextSnap, s.planVersionById)
      const fromGlobal = s.cuaGlobalSnapshot
        ? (s.cuaGlobalSnapshot.active_runs.find((r) => r.session_id === sessionId) ?? s.cuaGlobalSnapshot.active_runs[0] ?? null)
        : s.cuaSnapshot
      return {
        snapshots: upsertSnapshotWithLru(s.snapshots, sessionId, mergedSnap.snapshot, [s.activeSessionId, sessionId, ...s.splitPaneSessionIds]),
        planVersionById: mergedSnap.planVersionById,
        sessionErrors: clearSessionError(s.sessionErrors, sessionId),
        cuaSnapshot: nextSnap.active_cua ?? fromGlobal,
        loadingSessionId: s.loadingSessionId === sessionId ? null : s.loadingSessionId,
        permissionModeBySession: nextSnap.summary.permission_mode
          ? { ...s.permissionModeBySession, [sessionId]: nextSnap.summary.permission_mode }
          : s.permissionModeBySession,
      }
    })

    try {
      const [snap] = await Promise.all([
        loadFullSessionSnapshot(client, sessionId, {
          isStale: isLoadStale,
          onBaseSnapshot: (baseSnap) => { if (!isLoadStale()) commitSelectedSnap(baseSnap) },
          onHydrationErrors: (errs) => { if (!isLoadStale()) get().setSessionHydrationErrors(sessionId, errs) },
        }),
        get().hydrateSessionDraft(sessionId),
      ])
      if (isLoadStale()) return

      if (snap) {
        commitSelectedSnap(snap)
        get().reconcileSessionQueueAfterSnapshot(sessionId, snap, { autoDrain: true, recordInitialHeadSeq: true })
        void get().refreshAskWizards(sessionId, true)
        void get().refreshQuestionBubbles(sessionId, false)

        // SessionTimeline stream seq is independent from CanonicalSessionSnapshot.head_seq ledger space.
        // Always subscribe with fresh monotonic subscriptionId and sinceSeq: null.
        const handle = await client.subscribe(
          { kind: 'session_timeline', session_id: sessionId },
          {
            onEvent: (payload) => {
              if (transportSessionEpoch !== epoch || get().client !== client) return
              if (payload.channel === 'session_delta') {
                get().applyStreamDelta(payload.delta)
              }
            },
            onError: (error) => {
              if (transportSessionEpoch !== epoch || get().client !== client) return
              set((s) => ({
                sessionErrors: { ...s.sessionErrors, [sessionId]: { session_id: sessionId, error } },
              }))
            },
          },
          { sinceSeq: null },
        )
        if (token !== sessionLoadToken || transportSessionEpoch !== epoch || get().client !== client) {
          await handle.unsubscribe().catch(() => {})
          return
        }
        subRegistry.sessionSub = handle
      }
    } catch (err) {
      if (token !== sessionLoadToken || transportSessionEpoch !== epoch || get().client !== client) return
      set((s) => ({
        sessionErrors: {
          ...s.sessionErrors,
          [sessionId]: { session_id: sessionId, error: normalizeProtocolError(err) },
        },
      }))
    } finally {
      if (token === sessionLoadToken && get().loadingSessionId === sessionId) set({ loadingSessionId: null })
    }
  },

  setSessionDraft: (sessionId, text) => {
    set((s) => ({
      draftsBySession: { ...s.draftsBySession, [sessionId]: text },
    }))
    get().onSessionDraftMutated(sessionId, 'text')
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
    const prev = get().draftsBySession[sid] ?? ''
    get().setSessionDraft(sid, prev.trim().length > 0 ? `${prev.trimEnd()}\n${snippet}` : snippet)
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

  pickAndBindWorkspace: async (sessionId = null, opts) => {
    const { client } = get()
    set({ pickingWorkspace: true })
    try {
      const result = await client.pickAndBindWorkspace()
      if (get().client !== client) {
        set({ pickingWorkspace: false })
        return null
      }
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
        if (sessionId != null && !opts?.registerOnly) {
          await get().bindWorkspace(sessionId, scope)
          if (get().client !== client) {
            set({ pickingWorkspace: false })
            return null
          }
        }
        const [boundWsRes, debugRes] = await Promise.all([
          client.query({ op: 'list_bound_workspaces' }).catch(() => null),
          client.query({ op: 'debug_log_status' }).catch(() => null),
        ])
        if (get().client !== client) {
          set({ pickingWorkspace: false })
          return null
        }
        set((s) => ({
          boundWorkspaces:
            boundWsRes && boundWsRes.op === 'bound_workspaces'
              ? dedupeBoundWorkspaces([scope, ...boundWsRes.workspaces])
              : s.boundWorkspaces,
          debugLogStatus: debugRes && debugRes.op === 'debug_log_status' ? debugRes.status : s.debugLogStatus,
        }))
        await get().onLinkedWorktreeBound(scope.scope_id)
      }
      set({ pickingWorkspace: false })
      return result
    } catch (err) {
      set({ pickingWorkspace: false })
      if (get().client !== client) return null
      const error = normalizeProtocolError(err)
      if (error.code === 'user_cancelled') {
        return { status: 'cancelled' }
      }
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
      const affectedSummaryIds = get()
        .sessions.filter(
          (sess) =>
            sess.workspace.kind !== 'unbound' &&
            sess.workspace.scope_id === workspaceScopeId,
        )
        .map((sess) => sess.session_id)
      const affectedSessionIds = [...new Set<SessionId>([...affectedSnapshotIds, ...affectedSummaryIds])]
      const reloadIds = new Set<SessionId>(affectedSessionIds)
      if (activeSessionId) reloadIds.add(activeSessionId)

      const [boundWsRes, sessRes, debugRes, ...reloadedSnaps] = await Promise.all([
        client.query({ op: 'list_bound_workspaces' }).catch(() => null),
        client.query({ op: 'list_sessions', search: null, limit: 100 }).catch(() => null),
        client.query({ op: 'debug_log_status' }).catch(() => null),
        ...[...reloadIds].map((sid) =>
          loadFullSessionSnapshot(client, sid, {
            isStale: () => get().client !== client,
          }).catch(() => null),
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
        let nextPlanVersions = s.planVersionById
        for (const snap of reloadedSnaps) {
          if (snap) {
            const sid = snap.summary.session_id
            const mergedSnap = applyMonotonicSnapshotPlans(s.snapshots[sid], snap, nextPlanVersions)
            nextSnapshots[sid] = mergedSnap.snapshot
            nextPlanVersions = mergedSnap.planVersionById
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
          planVersionById: nextPlanVersions,
          debugLogStatus: debugRes && debugRes.op === 'debug_log_status' ? debugRes.status : s.debugLogStatus,
        }
      })
      get().clearWorkspaceWorkbenchState(workspaceScopeId, affectedSessionIds)
      get().clearIdeScopeBucket(workspaceScopeId)
      return true
    } catch (err) {
      // Honest failure: keep boundWorkspaces, sessions, snapshots & debugLogStatus untouched.
      set({ unbindingWorkspaceId: null })
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
    }
  },

  sendMessage: async (sessionId, explicitText, mentions = [], opts) => {
    const isolateComposer = Boolean(opts?.isolateComposer)
    const pre = get()
    const useComposerState = explicitText === undefined && !isolateComposer
    // INV-V44-07: Snapshot composer payload synchronously BEFORE any `await` so mid-flight `session_draft_updated(cleared)` cannot zero out input.
    const snapIn = opts?.snapshot
    const rawDraft = isolateComposer ? '' : (snapIn?.rawDraft ?? pre.draftsBySession[sessionId] ?? '')
    const snippets = useComposerState ? (snapIn?.snippets ?? pre.pastedSnippetsBySession[sessionId] ?? []) : []
    const text = useComposerState
      ? (snapIn?.composedText ?? (snippets.length > 0 ? composeOutgoingMessage(rawDraft, snippets) : rawDraft.trim()))
      : (explicitText ?? '').trim()
    // B1 strict isolation: background queue/steer sends (isolateComposer === true) MUST NOT read or mutate active composer draft/attachments/replyTo.
    const attachments = isolateComposer ? [] : (snapIn?.attachments ?? pre.attachmentsBySession[sessionId] ?? [])
    const richAttachments = isolateComposer ? [] : (snapIn?.richAttachments ?? pre.richAttachmentsBySession[sessionId] ?? [])
    const replyTo = isolateComposer ? null : (pre.replyToBySession[sessionId] ?? null)
    const pendingDiffAnnotations = isolateComposer ? [] : (pre.pendingDiffAnnotationsBySession[sessionId] ?? [])
    if (!isolateComposer) await get().prepareSessionDraftForSend(sessionId)
    const state = get()
    const attachmentTokens = richAttachments
      .filter((att) => !att.missingOnDisk && Boolean(att.attachmentToken))
      .map((att) => att.attachmentToken!)
    // Desktop-staged and persisted draft attachments travel strictly via `attachment_tokens` (never spoofed as inline `file_ref`).
    const convertedRichAttachments: MessageAttachment[] = richAttachments
      .filter((att) => !att.attachmentToken && !att.missingOnDisk && !att.persistedAttachmentId)
      .map((att) => ({
        kind: 'file_ref',
        display_path: att.virtualPath ?? att.fileName ?? att.label,
        mime_type: att.mimeType ?? null,
        byte_len: att.sizeBytes ?? 0,
      }))
    const allAttachments = filterOutboundInlineAttachments([...attachments, ...convertedRichAttachments])
    if (!text.trim() && allAttachments.length === 0 && attachmentTokens.length === 0) return false

    const snap = state.snapshots[sessionId]
    const sessionTarget = snap?.summary.target ?? state.sessions.find((x) => x.session_id === sessionId)?.target
    const isGroupSession = sessionTarget?.kind === 'group_chat'
    const activeGroup =
      sessionTarget?.kind === 'group_chat'
        ? state.groups.find((g) => g.group_id === sessionTarget.group_id)
        : undefined
    const uiReplyTarget = state.groupReplyTargetBySession[sessionId]
    const wireReplyTarget: ReplyTarget | null = isGroupSession
      ? uiReplyTarget?.mode === 'all'
        ? { kind: 'all' }
        : uiReplyTarget?.mode === 'bot'
          ? { kind: 'single_bot', bot_id: uiReplyTarget.botId }
          : activeGroup?.policy.routing_mode.kind === 'mention_only'
            ? null
            : { kind: 'smart' }
      : null

    const override = isGroupSession ? null : state.overrideBackendBySession[sessionId]
    if (!isolateComposer) {
      // Clear draft, pasted snippets, reply reference & attachments optimistically for user-driven sends.
      get().onSessionDraftSendOptimisticClear(sessionId)
      set((s) => ({
        draftsBySession: { ...s.draftsBySession, [sessionId]: '' },
        pastedSnippetsBySession: useComposerState
          ? { ...s.pastedSnippetsBySession, [sessionId]: [] }
          : s.pastedSnippetsBySession,
        attachmentsBySession: { ...s.attachmentsBySession, [sessionId]: [] },
        richAttachmentsBySession: { ...s.richAttachmentsBySession, [sessionId]: [] },
        replyToBySession: { ...s.replyToBySession, [sessionId]: null },
        pendingDiffAnnotationsBySession: { ...s.pendingDiffAnnotationsBySession, [sessionId]: [] },
        sessionErrors:
          s.sessionErrors[sessionId]?.error.code === 'unknown_side_effect_in_flight'
            ? s.sessionErrors
            : { ...s.sessionErrors, [sessionId]: null },
      }))
    } else {
      set((s) => ({
        sessionErrors:
          s.sessionErrors[sessionId]?.error.code === 'unknown_side_effect_in_flight'
            ? s.sessionErrors
            : { ...s.sessionErrors, [sessionId]: null },
      }))
    }
    const restoreComposerDraft = (sessionErr?: { session_id: SessionId; error: ProtocolError }) => {
      const restored = useComposerState ? rawDraft : text
      set((s) => {
        const cur = s.draftsBySession[sessionId] ?? ''
        const merged = cur && cur !== restored ? `${restored}\n${cur}` : restored
        return {
          draftsBySession: { ...s.draftsBySession, [sessionId]: merged },
          pastedSnippetsBySession: useComposerState ? { ...s.pastedSnippetsBySession, [sessionId]: snippets } : s.pastedSnippetsBySession,
          attachmentsBySession: { ...s.attachmentsBySession, [sessionId]: attachments },
          richAttachmentsBySession: { ...s.richAttachmentsBySession, [sessionId]: richAttachments },
          replyToBySession: { ...s.replyToBySession, [sessionId]: replyTo },
          pendingDiffAnnotationsBySession: {
            ...s.pendingDiffAnnotationsBySession,
            [sessionId]: [...pendingDiffAnnotations, ...(s.pendingDiffAnnotationsBySession[sessionId] ?? []).filter((x) => !pendingDiffAnnotations.some((p) => p.id === x.id))].slice(0, MAX_DIFF_ANNOTATIONS_PER_MESSAGE),
          },
          ...(sessionErr && s.sessionErrors[sessionId]?.error.code !== 'unknown_side_effect_in_flight' ? { sessionErrors: { ...s.sessionErrors, [sessionId]: sessionErr } } : {}),
        }
      })
      get().onSessionDraftSendFailed(sessionId, get().draftsBySession[sessionId] ?? restored)
    }

    try {
      const retireQueuedItemId = get().getPendingRetireQueuedItemId(sessionId)
      const sendCmd: SendMessageCommandV45 = {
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
        ...(pendingDiffAnnotations.length > 0 ? { diff_annotations: pendingDiffAnnotations.map((a) => a.ref) } : {}),
        ...(retireQueuedItemId ? { retire_queued_item_id: retireQueuedItemId } : {}),
      }
      const res = await state.client.command(sendCmd)
      if (res.op === 'message_accepted') {
        get().registerDispatchedTurns(sessionId, res.dispatched_turn_ids ?? [])
        set((s) => ({ sessionErrors: clearSessionError(s.sessionErrors, sessionId) }))
        if (text.trim()) {
          get().recordSentPrompt(sessionId, text)
        }
        // B4b / B1: revoke composer ObjectURLs ONLY for non-isolated sends after daemon accepts.
        if (!isolateComposer) {
          const forceClearServerDraft = (res.dispatched_turn_ids?.length ?? 0) === 0
          get().onSessionDraftSendAccepted(sessionId, { forceClearServerDraft })
          revokeAttachmentObjectUrls(richAttachments)
        }
        if (override) {
          set((s) => {
            const cur = s.overrideBackendBySession[sessionId]
            if (!cur || cur.backend_id !== override.backend_id || cur.model_id !== override.model_id) {
              return s
            }
            if (state.client.mode === 'tauri') {
              const sel = s.activeModelSelectionBySession[sessionId]
              const selMatches = Boolean(
                sel &&
                  sel.next_turn_backend_id === cur.backend_id &&
                  sel.next_turn_model_id === cur.model_id,
              )
              const sessTarget =
                s.snapshots[sessionId]?.summary.target ??
                s.sessions.find((x) => x.session_id === sessionId)?.target
              const bot =
                sessTarget?.kind === 'direct_bot'
                  ? s.bots.find((b) => b.bot_id === sessTarget.bot_id)
                  : undefined
              const chain = bot
                ? s.fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)
                : undefined
              const slot0 = chain?.slots[0]
              const chainMatches = Boolean(
                slot0 &&
                  slot0.backend_id === cur.backend_id &&
                  slot0.model_id === cur.model_id,
              )
              if (!selMatches && !chainMatches) {
                return s
              }
            }
            return {
              overrideBackendBySession: { ...s.overrideBackendBySession, [sessionId]: null },
            }
          })
        }
        const loadedSnap = await loadFullSessionSnapshot(state.client, sessionId, {
          isStale: () => get().client !== state.client,
        })
        if (loadedSnap && get().client === state.client) {
          set((s) => {
            const staleBackgroundRunning =
              sessionId !== s.activeSessionId &&
              s.activeRunsSnapshotAtMs !== null &&
              s.activeRunsSnapshotAtMs > loadedSnap.summary.updated_at_ms &&
              !s.activeRuns.some((r) => r.session_id === sessionId)
            const normalizedSnap = staleBackgroundRunning
              ? {
                  ...loadedSnap,
                  summary: loadedSnap.summary.is_running
                    ? { ...loadedSnap.summary, is_running: false }
                    : loadedSnap.summary,
                  active_turns: loadedSnap.active_turns.length > 0 ? [] : loadedSnap.active_turns,
                }
              : loadedSnap
            const mergedSnap = applyMonotonicSnapshotPlans(s.snapshots[sessionId], normalizedSnap, s.planVersionById)
            return {
              snapshots: upsertSnapshotWithLru(s.snapshots, sessionId, mergedSnap.snapshot, [s.activeSessionId, sessionId, ...s.splitPaneSessionIds]),
              planVersionById: mergedSnap.planVersionById,
              sessions: s.sessions.map((x) => (x.session_id === sessionId ? normalizedSnap.summary : x)),
            }
          })
        }
        return true
      }
      if (!isolateComposer) restoreComposerDraft()
      return false
    } catch (err) {
      const error = normalizeProtocolError(err)
      const preserveUnknownError =
        get().sessionErrors[sessionId]?.error.code === 'unknown_side_effect_in_flight'
      if (!isolateComposer) {
        restoreComposerDraft({ session_id: sessionId, error })
      } else {
        set((s) => ({
          sessionErrors:
            s.sessionErrors[sessionId]?.error.code === 'unknown_side_effect_in_flight'
              ? s.sessionErrors
              : { ...s.sessionErrors, [sessionId]: { session_id: sessionId, error } },
        }))
      }
      if (preserveUnknownError) {
        pushErrorToast(error)
      }
      return false
    }
  },

  cancelActiveTurn: async (sessionId) => {
    const turnId = resolveActiveTurnIdForCancel(get(), sessionId)
    if (!turnId) return true
    try {
      await get().client.command({ op: 'cancel_turn', session_id: sessionId, turn_id: turnId })
      return true
    } catch (err) {
      const error = normalizeProtocolError(err)
      pushErrorToast(error)
      return false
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
    if (delta.kind === 'verify_pulse_updated' || delta.kind === 'shadow_precompact_ready') { get().applyCodeIntelStreamDelta(delta); return }
    if (delta.kind === 'clone_progress') { get().applyCloneProgressStreamDelta(delta); return }
    if (delta.kind === 'session_draft_updated') { get().applySessionDraftUpdated(delta); return }
    if (
      delta.kind === 'question_wizard_opened' || delta.kind === 'question_wizard_updated' ||
      delta.kind === 'question_bubble_opened' || delta.kind === 'question_bubble_resolved'
    ) { get().applyAskCollabStreamDelta(delta); return }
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

    if (
      delta.kind === 'context_epoch_rotated' || delta.kind === 'context_epoch_reverted' ||
      delta.kind === 'epoch_reminder_suggested' || delta.kind === 'rotation_confirm_suggested'
    ) {
      get().applyContextEpochStreamDelta(delta)
      return
    }

    if (delta.kind === 'reasoning_delta' || delta.kind === 'text_delta') {
      const existing = state.liveTurnsBySession[sessionId]?.[delta.turn_id] ?? state.liveTurns[sessionId]
      if (!existing || existing.turn_id !== delta.turn_id) return
      streamCoalescer.enqueue(delta, existing.attempt_epoch, existing.last_seq)
      return
    }
    streamCoalescer.flush(sessionId)
    const freshLive = get().liveTurnsBySession[sessionId]?.[delta.turn_id] ?? get().liveTurns[sessionId]
    if (freshLive && freshLive.turn_id === delta.turn_id) {
      if (delta.attempt_epoch < freshLive.attempt_epoch) return
      if (delta.attempt_epoch === freshLive.attempt_epoch && delta.seq <= freshLive.last_seq) return
    }

    switch (delta.kind) {
      case 'turn_started': {
        if (get().isStaleReplayedTurnStarted(sessionId, delta.turn_id, delta.timestamp_ms)) break
        streamCoalescer.clear(sessionId)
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
        get().noteWaveTurnStarted(sessionId, delta.turn_id, fresh)
        get().dismissSteerOutcome(sessionId)
        get().clearCompletedWhileSteering(sessionId)
        break
      }

      case 'tool_event': {
        let shouldBumpTree = false
        let transitionedToPendingApproval = false
        set((s) => {
          const cur = s.liveTurnsBySession[sessionId]?.[delta.turn_id] ?? s.liveTurns[sessionId]
          if (!cur || cur.turn_id !== delta.turn_id) return s
          if (delta.attempt_epoch < cur.attempt_epoch) return s
          const idx = cur.tool_receipts.findIndex((r) => r.call_id === delta.receipt.call_id)
          const prevReceipt = idx >= 0 ? cur.tool_receipts[idx] : null
          const prevStatus = prevReceipt?.status ?? null
          if (
            delta.receipt.tier === 'write_or_command_card' &&
            (delta.receipt.status === 'committed' || delta.receipt.status === 'outcome_unknown') &&
            (prevStatus !== delta.receipt.status || prevReceipt?.digest !== delta.receipt.digest)
          ) {
            shouldBumpTree = true
          }
          const wasPendingApproval = Boolean(
            prevReceipt?.payload?.kind === 'approval' && prevReceipt.payload.resolution == null,
          )
          const isPendingApproval = Boolean(
            delta.receipt.payload?.kind === 'approval' && delta.receipt.payload.resolution == null,
          )
          if (
            (!wasPendingApproval && isPendingApproval) ||
            (delta.receipt.status === 'outcome_unknown' && prevStatus !== 'outcome_unknown')
          ) {
            transitionedToPendingApproval = true
          }
          const receipts = [...cur.tool_receipts]
          if (idx >= 0) receipts[idx] = delta.receipt
          else receipts.push(delta.receipt)
          const updatedTurn = { ...cur, attempt_epoch: delta.attempt_epoch, last_seq: delta.seq, tool_receipts: receipts }
          const nextSessTurns = { ...(s.liveTurnsBySession[sessionId] ?? {}), [delta.turn_id]: updatedTurn }
          return {
            liveTurnsBySession: { ...s.liveTurnsBySession, [sessionId]: nextSessTurns },
            liveTurns: s.liveTurns[sessionId]?.turn_id === delta.turn_id ? { ...s.liveTurns, [sessionId]: updatedTurn } : s.liveTurns,
          }
        })
        if (shouldBumpTree) {
          const st = get()
          const ws = st.snapshots[sessionId]?.summary.workspace ?? st.sessions.find((x) => x.session_id === sessionId)?.workspace
          if (ws && ws.kind !== 'unbound') st.bumpWorkspaceTreeVersion(ws.scope_id)
        }
        if (transitionedToPendingApproval) {
          void get().refreshNeedsYou(null)
        }
        break
      }

      case 'turn_completed': {
        if (get().isStaleReplayedTurnCompleted(sessionId, delta.turn_id, delta.committed_seq)) break
        if ((get().recoveryQueue?.entries.length ?? 0) > 0) void get().refreshRecoveryCheckpoints(false)
        const blockedByInFlightDispatch = get().isQueueDispatchInFlight(sessionId)
        const currentLive = get().liveTurnsBySession[sessionId]?.[delta.turn_id] ?? get().liveTurns[sessionId]
        if (delta.live_tok_per_sec != null && delta.live_tok_per_sec > 0) get().recordCompletedTurnRate(sessionId, delta.turn_id, delta.live_tok_per_sec, currentLive?.ttft_ms ?? get().getObservedTurnTtft(delta.turn_id, delta.attempt_epoch))
        const matchesActiveLive = !currentLive || currentLive.turn_id === delta.turn_id
        if (blockedByInFlightDispatch && matchesActiveLive) {
          get().markTurnCompletedWhileSteering(sessionId, delta.turn_id)
        }
        if (matchesActiveLive) {
          const st = get()
          const ws = st.snapshots[sessionId]?.summary.workspace ?? st.sessions.find((x) => x.session_id === sessionId)?.workspace
          if (ws && ws.kind !== 'unbound') st.bumpWorkspaceTreeVersion(ws.scope_id)
        }
        if (blockedByInFlightDispatch) {
          get().noteWaveTurnSettled(sessionId, delta.turn_id, 'completed')
          set((s) => ({ sessionErrors: clearSessionError(s.sessionErrors, sessionId) }))
        } else {
          set((s) => {
            const activeTurn = s.liveTurnsBySession[sessionId]?.[delta.turn_id] ?? (s.liveTurns[sessionId]?.turn_id === delta.turn_id ? s.liveTurns[sessionId] : undefined)
            const nextSessTurns = activeTurn ? { ...(s.liveTurnsBySession[sessionId] ?? {}), [delta.turn_id]: { ...activeTurn, status: 'completed' as const } } : s.liveTurnsBySession[sessionId]
            const anyStreaming = Object.values(nextSessTurns ?? {}).some((t) => t.status === 'streaming')
            return {
              sessions: anyStreaming ? s.sessions : s.sessions.map((x) => (x.session_id === sessionId ? { ...x, is_running: false } : x)),
              sessionErrors: clearSessionError(s.sessionErrors, sessionId),
              ...(nextSessTurns ? { liveTurnsBySession: { ...s.liveTurnsBySession, [sessionId]: nextSessTurns } } : {}),
              ...(activeTurn && s.liveTurns[sessionId]?.turn_id === delta.turn_id
                ? { liveTurns: { ...s.liveTurns, [sessionId]: { ...activeTurn, status: 'completed' as const } } }
                : {}),
            }
          })
        }
        const expectedClient = get().client
        let latestSnap: CanonicalSessionSnapshot | null = null
        void get()
          .refreshSessionSnapshot(sessionId)
          .then((snap) => {
            latestSnap = snap
            if (get().client !== expectedClient) return undefined
            const stillAwaitingTurn = Boolean(get().liveTurnsBySession[sessionId]?.[delta.turn_id] ?? (get().liveTurns[sessionId]?.turn_id === delta.turn_id))
            const hasCommittedEntry =
              snap != null &&
              snap.entries.some(
                (e) =>
                  (delta.committed_seq != null && e.seq === delta.committed_seq) ||
                  (delta.committed_seq == null && e.kind.kind === 'assistant_message' && e.kind.turn_id === delta.turn_id),
              )
            const missingCommittedTurn =
              snap != null &&
              !hasCommittedEntry &&
              ((delta.committed_seq != null && snap.head_seq < delta.committed_seq) || snap.truncated)
            if (stillAwaitingTurn && missingCommittedTurn) {
              return get().refreshSessionSnapshot(sessionId).then((s2) => { latestSnap = s2 ?? latestSnap })
            }
            return undefined
          })
          .catch(() => undefined)
          .finally(() => {
            if (get().client !== expectedClient) return
            const { remainingCount, waveHadFailure } = get().noteWaveTurnSettled(sessionId, delta.turn_id, 'completed')
            if (!blockedByInFlightDispatch && remainingCount === 0 && !waveHadFailure) {
              get().reconcileSessionQueueAfterSnapshot(sessionId, latestSnap ?? get().snapshots[sessionId] ?? null, { autoDrain: true })
            }
            const st = get()
            const activeWbTab = st.workbenchTabs.find((tb) => tb.id === st.activeWorkbenchTabId) ?? st.workbenchTabs[0]
            if (st.sidecarOpen && activeWbTab?.kind === 'diff' && st.activeSessionId === sessionId) {
              void st.loadTurnDiff(sessionId, undefined, { silent: true })
            } else {
              st.invalidateTurnDiff(sessionId)
            }
          })
        break
      }

      case 'turn_failed': {
        const currentState = get()
        const activeLive = currentState.liveTurnsBySession[sessionId]?.[delta.turn_id] ?? (currentState.liveTurns[sessionId]?.turn_id === delta.turn_id ? currentState.liveTurns[sessionId] : undefined)
        const isLiveMatchingTurn = Boolean(activeLive)
        if (!isLiveMatchingTurn && hasAssistantAfterLastUser(currentState.snapshots[sessionId])) {
          break
        }
        if (
          delta.error.code === 'unknown_side_effect_in_flight' &&
          !isLiveMatchingTurn &&
          currentState.recoveryQueue !== null &&
          !currentState.recoveryQueue.entries.some(
            (c) =>
              c.session_id === sessionId &&
              c.status !== 'completed' &&
              c.status !== 'cancelled' &&
              c.disposition.kind !== 'terminal',
          )
        ) {
          break
        }
        const failedWs = currentState.snapshots[sessionId]?.summary.workspace ?? currentState.sessions.find((x) => x.session_id === sessionId)?.workspace
        if (failedWs && failedWs.kind !== 'unbound') currentState.bumpWorkspaceTreeVersion(failedWs.scope_id)
        get().clearCompletedWhileSteering(sessionId)
        const fallbackSlot =
          currentState.overrideBackendBySession[sessionId] ??
          currentState.fallbackChains.find(
            (c) => c.chain_id === currentState.bots.find((b) => b.bot_id === delta.bot_id)?.fallback_chain_id,
          )?.slots[0]
        const enrichedError = enrichTurnFailedProtocolError(delta.error, {
          backendId: activeLive?.backend_id ?? fallbackSlot?.backend_id,
          modelId: activeLive?.model_id ?? fallbackSlot?.model_id,
          committedToolCount: activeLive?.tool_receipts.filter((r) => r.status === 'committed').length ?? 0,
        })
        get().noteWaveTurnSettled(sessionId, delta.turn_id, 'failed', { errorCode: delta.error.code })
        set((s) => ({
          sessionErrors: {
            ...s.sessionErrors,
            [sessionId]: { session_id: sessionId, turn_id: delta.turn_id, bot_id: delta.bot_id, error: enrichedError },
          },
        }))
        if (
          delta.error.code === 'unknown_side_effect_in_flight' ||
          (get().recoveryQueue?.entries.length ?? 0) > 0
        ) {
          void get().refreshRecoveryCheckpoints(false)
        }
        void get().refreshAskWizards(sessionId, true).catch(() => {})
        void get().refreshNeedsYou(null).catch(() => {})
        const expectedClient = get().client
        const expectedEpoch = transportSessionEpoch
        void Promise.resolve()
          .then(() => {
            if (get().client !== expectedClient || transportSessionEpoch !== expectedEpoch) return undefined
            return get().refreshSessionSnapshot(sessionId)
          })
          .catch(() => {})
        break
      }

      case 'turn_cancelled': {
        const st = get()
        const ws = st.snapshots[sessionId]?.summary.workspace ?? st.sessions.find((x) => x.session_id === sessionId)?.workspace
        if (ws && ws.kind !== 'unbound') st.bumpWorkspaceTreeVersion(ws.scope_id)
        get().clearCompletedWhileSteering(sessionId)
        if (st.liveTurnsBySession[sessionId]?.[delta.turn_id] || st.liveTurns[sessionId]?.turn_id === delta.turn_id) {
          get().noteWaveTurnSettled(sessionId, delta.turn_id, 'cancelled')
        }
        if ((get().recoveryQueue?.entries.length ?? 0) > 0) void get().refreshRecoveryCheckpoints(false)
        break
      }

      case 'turn_steered': {
        get().recordTurnSteeredEvent(delta)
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
    set({ composeError: null })
    try {
      const res = await client.command({
        op: 'confirm_compose_draft',
        request: {
          draft_id: composeDraft.draft_id,
          edited_draft: composeDraft,
          start_session: startSession,
        },
      })
      if (get().client !== client) return
      if (res.op === 'compose_draft_confirmed') {
        if (subRegistry.draftSub) {
          await subRegistry.draftSub.unsubscribe().catch(() => {})
          subRegistry.draftSub = null
          subRegistry.draftSubDraftId = null
        }
        if (get().client !== client) return
        const createdGroups = res.created_group ? [res.created_group] : []
        const startedSessions = res.started_session ? [res.started_session] : []
        set((s) => ({
          composeDraft: null,
          composeDraftId: null,
          composeLoading: false,
          composeCancelling: false,
          composeCancelled: false,
          composeError: null,
          bots: upsertById(s.bots, res.created_bots, (b) => b.bot_id),
          groups: upsertById(s.groups, createdGroups, (g) => g.group_id),
          sessions: upsertById(s.sessions, startedSessions, (x) => x.session_id, true),
        }))
        const [botsRes, groupsRes, chainsRes, sessRes] = await Promise.all([
          client.query({ op: 'list_bots' }).catch(() => null),
          client.query({ op: 'list_groups' }).catch(() => null),
          client.query({ op: 'list_fallback_chains' }).catch(() => null),
          client.query({ op: 'list_sessions', search: null, limit: 100 }).catch(() => null),
        ])
        if (get().client !== client) return
        set((s) => ({
          bots: upsertById(botsRes?.op === 'bot_list' ? botsRes.bots : s.bots, res.created_bots, (b) => b.bot_id),
          groups: upsertById(groupsRes?.op === 'group_list' ? groupsRes.groups : s.groups, createdGroups, (g) => g.group_id),
          fallbackChains: chainsRes?.op === 'fallback_chain_list' ? chainsRes.chains : s.fallbackChains,
          sessions: upsertById(
            sessRes?.op === 'session_list' ? sessRes.sessions : s.sessions,
            startedSessions,
            (x) => x.session_id,
            true,
          ),
        }))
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
      if (get().client === client) {
        set({ composeError: normalizeProtocolError(err) })
      }
    }
  },

  saveBotIdentityAndSoul: async (botId, displayName, markdown) => {
    const { client, bots } = get()
    const bot = bots.find((b) => b.bot_id === botId)
    if (!bot) return false
    try {
      const trimmedName = displayName.trim()
      const res =
        trimmedName && trimmedName !== bot.display_name
          ? await client.command({
              op: 'upsert_bot',
              bot_id: bot.bot_id,
              display_name: trimmedName,
              color_token: bot.color_token,
              soul_markdown: markdown,
              fallback_chain_id: bot.fallback_chain_id,
              tool_permissions: bot.tool_permissions,
            })
          : await client.command({
              op: 'update_bot_soul',
              bot_id: bot.bot_id,
              expected_soul_rev: bot.soul.soul_rev,
              markdown,
            })
      if (get().client !== client) return false
      if (res.op !== 'bot_saved' && res.op !== 'bot_soul_updated') return false
      set((s) => {
        const nextBots =
          res.op === 'bot_saved'
            ? upsertById(s.bots, [res.bot], (b) => b.bot_id)
            : s.bots.map((b) =>
                b.bot_id === res.bot_id ? { ...b, soul: res.soul, updated_at_ms: res.soul.updated_at_ms } : b,
              )
        return {
          bots: nextBots,
          soulPolishPreview: null,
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
    } catch (err) {
      if (get().client === client) pushErrorToast(normalizeProtocolError(err))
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
    const { client, backends, fallbackChains } = get()
    const trimmedName = displayName.trim() || 'New Bot'
    const realBackend = backends.find((b) => isBackendDispatchReady(b) && !isDemoBackend(b)) ?? null
    try {
      let chainId = fallbackChains[0]?.chain_id ?? 'chain-primary'
      let savedChain: FallbackChain | null = null
      if (realBackend) {
        const m0 = normalizeBackendModels(realBackend)[0] ?? {
          id: realBackend.available_models[0] ?? 'default',
        }
        const defaultEffort = resolveAuthoritativeDefaultEffort(m0)
        const wireEffort = defaultEffort ? toDaemonWireEffort(m0, defaultEffort) : null
        const chainRes = await client.command({
          op: 'upsert_fallback_chain',
          chain_id: null,
          name: `${trimmedName} Chain`,
          shared: false,
          slots: [
            {
              backend_id: realBackend.backend_id,
              model_id: m0.id,
              effort: wireEffort,
              permission_profile: null,
              health: { kind: 'ready' },
            },
          ],
        })
        if (get().client !== client) return null
        if (chainRes.op !== 'fallback_chain_saved') {
          throw new Error('Failed to create dedicated fallback chain')
        }
        savedChain = chainRes.chain
        chainId = savedChain.chain_id
      }
      const res = await client.command({
        op: 'upsert_bot',
        bot_id: null,
        display_name: trimmedName,
        color_token: 'c5',
        soul_markdown: '',
        fallback_chain_id: chainId,
        tool_permissions: { kind: 'standard_workspace' },
      })
      if (get().client !== client) return null
      if (res.op === 'bot_saved') {
        set((s) => ({
          fallbackChains: savedChain
            ? [...s.fallbackChains.filter((c) => c.chain_id !== savedChain.chain_id), savedChain]
            : s.fallbackChains,
          bots: [...s.bots, res.bot],
          selectedBotId: res.bot.bot_id,
          selectedGroupId: null,
        }))
        return res.bot
      }
      return null
    } catch (err) {
      if (get().client === client) {
        const error = normalizeProtocolError(err)
        pushErrorToast(error)
      }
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

  createManualGroup: async ({ displayName, memberBotIds, policy }) => {
    const deduped = Array.from(new Set(memberBotIds))
    if (deduped.length === 0) return null
    if (policy.routing_mode.kind === 'lead_bot' && !deduped.includes(policy.routing_mode.lead_bot_id)) return null
    try {
      const res = await get().client.command({
        op: 'upsert_group',
        group_id: null,
        display_name: displayName.trim() || 'New Group',
        color_token: 'c6',
        member_bot_ids: deduped,
        policy,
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
      pushErrorToast(normalizeProtocolError(err)); return null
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
    const activeClient = get().client
    const epoch = transportSessionEpoch
    set({ probingBackends: true })
    try {
      const res = await activeClient.command({
        op: 'probe_all_backends',
        include_login_shell_path: true,
      })
      if (transportSessionEpoch !== epoch || get().client !== activeClient) return null
      if (res.op === 'backends_probed') {
        set({ backends: res.backends, probingBackends: false })
        if (shouldNotify) {
          const { text, tone, summary } = formatEngineProbeToast(res.backends)
          probeToastSettlementUntilMs =
            summary.probing > 0 ? Date.now() + PROBE_SETTLEMENT_WINDOW_MS : 0
          get().pushToast({
            tone,
            text,
            replaceKey: 'engines:probe-complete',
          })
        }
        return res.backends
      } else {
        set({ probingBackends: false })
        return null
      }
    } catch (err) {
      if (transportSessionEpoch !== epoch || get().client !== activeClient) return null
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
        get().cacheBackendModelUsageReport(res.report, dimension)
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
    if (!t.replaceKey && t.tone === 'err') {
      const existing = get().toasts.find(
        (x) => x.tone === 'err' && x.text === t.text && x.code === t.code,
      )
      if (existing) return existing.id
    }
    const id = toastSeq++
    const durationMs = t.durationMs ?? (t.tone === 'err' ? ERROR_TOAST_DURATION_MS : undefined)
    set((s) => {
      const remaining = t.replaceKey
        ? s.toasts.filter((x) => {
            if (x.replaceKey === t.replaceKey) {
              clearToastTimers(x.id)
              return false
            }
            return true
          })
        : s.toasts
      if (remaining.length > 4) {
        for (const evicted of remaining.slice(0, remaining.length - 4)) {
          clearToastTimers(evicted.id)
        }
      }
      return { toasts: [...remaining.slice(-4), { ...t, durationMs, id }] }
    })
    const baseMs = durationMs ?? DEFAULT_TOAST_DURATION_MS
    if (Number.isFinite(baseMs)) {
      const safeBaseMs = Math.max(0, baseMs)
      const hardTtlMs = safeBaseMs <= 5000 ? Math.min(safeBaseMs + 3000, 8000) : safeBaseMs + 2000
      const entry: ToastTimerEntry = {
        normalTimer: null,
        hardTimer: null,
        remainingNormalMs: safeBaseMs,
        normalStartedAt: Date.now(),
        paused: false,
      }
      toastTimers.set(id, entry)
      scheduleNormalToastTimer(id, entry, safeBaseMs)
      entry.hardTimer = setTimeout(() => {
        const current = toastTimers.get(id)
        if (current) current.hardTimer = null
        useAppStore.getState().dismissToast(id)
      }, hardTtlMs)
    }
    return id
  },

  dismissToast: (id) => {
    clearToastTimers(id)
    const dismissed = get().toasts.find((x) => x.id === id)
    if (dismissed?.replaceKey === 'engines:probe-complete') {
      probeToastSettlementUntilMs = 0
    }
    set((s) => ({ toasts: s.toasts.filter((x) => x.id !== id) }))
  },

  setToastHoverPaused: (id, paused) => {
    const entry = toastTimers.get(id)
    if (!entry) return
    if (paused) {
      // Hover pause only pauses the normal timer and ONLY when document is visible; hard TTL is never paused.
      if (typeof document !== 'undefined' && document.hidden) return
      if (entry.paused) return
      entry.paused = true
      if (entry.normalTimer !== null) {
        clearTimeout(entry.normalTimer)
        entry.normalTimer = null
        entry.remainingNormalMs = Math.max(0, entry.remainingNormalMs - (Date.now() - entry.normalStartedAt))
      }
      return
    }
    if (!entry.paused) return
    entry.paused = false
    scheduleNormalToastTimer(id, entry, entry.remainingNormalMs)
  },

  requestConfirm: (confirmReq) => set({ confirmReq }),
  clearConfirm: () => set({ confirmReq: null }),
  }
})

// INV-ADE-09: Ensure ANY path that changes or clears `activeSessionId` (including to `null` outside
// `selectSession`, e.g. deleteSession) immediately clears session-scoped managed process state.
useAppStore.subscribe((state, prev) => {
  if (state.activeSessionId !== prev.activeSessionId) {
    clearHighlightCache(); state.pruneTerminalAskWizards(state.activeSessionId); state.clearPreviewBlobUrls(); if (state.activeSessionId) persistLastActiveSessionId(state.activeSessionId)
  }
  if (
    state.activeSessionId !== prev.activeSessionId &&
    (state.managedProcSessionId !== state.activeSessionId ||
      state.managedProcesses.length > 0 ||
      state.managedPorts.length > 0)
  ) {
    state.onManagedProcSessionChanged(state.activeSessionId)
  }
  const prevScopeId = resolveActiveWorkspaceScopeId(prev)
  const nextScopeId = resolveActiveWorkspaceScopeId(state)
  if (state.client !== prev.client) {
    state.resetIdeWorkspaceScopeState(nextScopeId)
    state.resetGitSearchState()
    state.resetContextEpochState()
    state.resetMcpHooksState()
    state.resetAskCollabState()
  } else if (nextScopeId !== prevScopeId) {
    state.syncIdeWorkspaceScope(nextScopeId)
  }
  if (state.ideTreeFocusNonce > state.ideConsumedTreeFocusNonce) {
    const prevTabKind =
      (prev.workbenchTabs.find((tb) => tb.id === prev.activeWorkbenchTabId) ?? prev.workbenchTabs[0] ?? null)?.kind ??
      null
    const nextTabKind =
      (state.workbenchTabs.find((tb) => tb.id === state.activeWorkbenchTabId) ?? state.workbenchTabs[0] ?? null)
        ?.kind ?? null
    const wasIdeOpen = prev.sidecarOpen && prevTabKind === 'ide'
    const isIdeOpen = state.sidecarOpen && nextTabKind === 'ide'
    if (
      (prev.sidecarOpen && !state.sidecarOpen) ||
      (wasIdeOpen && !isIdeOpen) ||
      state.activeSessionId !== prev.activeSessionId ||
      nextScopeId !== prevScopeId
    ) {
      state.markIdeTreeFocusConsumed(state.ideTreeFocusNonce)
    }
  }
})

export const useUiStore = useAppStore
export { MEMORY_UNDO_WINDOW_MS }
