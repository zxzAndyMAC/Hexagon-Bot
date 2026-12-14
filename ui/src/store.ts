// Central Zustand state store for Hexagon v2 (Views 1-4 + AppShell + Transport lifecycle).
// Directly consumes zero-drift types from @hexagon/protocol-ts; only transient UI state is defined locally.
import { create } from 'zustand'
import {
  MEMORY_UNDO_WINDOW_MS,
  type AgentBackendStatus,
  type AssemblyDraft,
  type BackendId,
  type BackendKind,
  type Bot,
  type BotId,
  type CanonicalSessionSnapshot,
  type ComposeDraftKind,
  type CuaControlAction,
  type CuaRunSnapshot,
  type ElementAnnotation,
  type FallbackChain,
  type FallbackChainId,
  type FallbackSlot,
  type Group,
  type GroupId,
  type GroupPolicy,
  type GuideAction,
  type GuideResult,
  type MemoryEntry,
  type MemoryId,
  type MemoryKind,
  type MemoryScope,
  type MessageAttachment,
  type MidTurnSwitchPolicy,
  type ProtocolError,
  type SafeU64,
  type SessionId,
  type SessionSummary,
  type SessionTarget,
  type SoulPolishMode,
  type SoulPolishResult,
  type StreamDeltaEvent,
  type ToolReceiptSummary,
  type TurnId,
  type UsageAttributionDimension,
  type UsageExportFormat,
  type UsageExportPayload,
  type UsageMicroCardTick,
  type UsageReport,
  type UsageWindow,
  type WorkspaceScope,
} from '@hexagon/protocol-ts'
import { themeSlice, type ThemeSlice } from './storeTheme'
import type { ActionId } from './keymap'
import type { ToastTone } from './components/ui/sonner'
import {
  createHexClient,
  normalizeProtocolError,
  type HexClient,
  type StreamSubscriptionHandle,
} from './transport'
import { SIDEBAR_DEFAULT_WIDTH, SIDECAR_DEFAULT_WIDTH } from './layout'

export type MainView = 'chat' | 'bots' | 'usage'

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
}

export interface AppState extends ThemeSlice {
  // Transport & connection readiness (no undefined events; probed via protocol_info)
  client: HexClient
  connected: boolean
  connectionError: ProtocolError | null
  bootstrapping: boolean

  // Shell layout
  activeView: MainView
  sidebarWidth: number
  sidebarCollapsed: boolean
  sidecarOpen: boolean
  sidecarWidth: number
  sidecarFullWidth: boolean
  focusMode: boolean
  commandPaletteOpen: boolean

  // View 4 transient UI state
  browserAnnotateMode: boolean
  browserDevToolsOpen: boolean
  browserUrl: string

  // Domain entities (strictly @hexagon/protocol-ts types)
  sessions: SessionSummary[]
  activeSessionId: SessionId | null
  sessionSearch: string
  snapshots: Record<SessionId, CanonicalSessionSnapshot>
  liveTurns: Record<SessionId, LiveTurnState>
  sessionErrors: Record<SessionId, SessionInlineError | null>
  draftsBySession: Record<SessionId, string>
  attachmentsBySession: Record<SessionId, MessageAttachment[]>
  overrideBackendBySession: Record<SessionId, { backend_id: BackendId; model_id: string } | null>

  bots: Bot[]
  groups: Group[]
  fallbackChains: FallbackChain[]
  memories: MemoryEntry[]
  selectedBotId: BotId | null
  selectedGroupId: GroupId | null
  composeDraft: AssemblyDraft | null
  composeLoading: boolean
  composeError: ProtocolError | null
  soulPolishPreview: SoulPolishResult | null

  backends: AgentBackendStatus[]
  backendFilter: BackendKind | null
  probingBackends: boolean
  usageWindow: UsageWindow
  usageDimension: UsageAttributionDimension
  usageReport: UsageReport | null
  usageMicroCard: UsageMicroCardTick | null
  lastExport: UsageExportPayload | null

  cuaSnapshot: CuaRunSnapshot | null
  cuaError: ProtocolError | null
  cuaAnnouncement: string

  // Feedback queues
  toasts: Toast[]
  confirmReq: ConfirmReq | null

  // Actions
  setClient: (client: HexClient) => Promise<void>
  bootstrap: () => Promise<void>
  disposeTransport: () => Promise<void>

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
  toggleBrowserAnnotateMode: () => void
  setBrowserAnnotateMode: (on: boolean) => void
  toggleBrowserDevTools: () => void
  setBrowserUrl: (url: string) => void

  setSessionSearch: (q: string) => void
  selectSession: (sessionId: SessionId) => Promise<void>
  createNewSession: (target?: SessionTarget, workspace?: WorkspaceScope, title?: string) => Promise<SessionSummary | null>
  setSessionDraft: (sessionId: SessionId, text: string) => void
  insertComposerText: (snippet: string) => void
  attachElementAnnotation: (annotation: ElementAnnotation) => void
  addAttachment: (sessionId: SessionId, attachment: MessageAttachment) => void
  removeAttachment: (sessionId: SessionId, index: number) => void
  setSessionBackendOverride: (sessionId: SessionId, override: { backend_id: BackendId; model_id: string } | null) => void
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
  saveBotIdentityAndSoul: (botId: BotId, displayName: string, markdown: string) => Promise<boolean>
  polishBotSoul: (botId: BotId, mode: SoulPolishMode) => Promise<void>
  clearSoulPolishPreview: () => void
  createManualBot: (displayName: string) => Promise<Bot | null>
  createManualGroup: (displayName: string) => Promise<Group | null>
  saveGroup: (groupId: GroupId, displayName: string, memberBotIds: BotId[], policy: GroupPolicy) => Promise<void>
  saveFallbackChain: (chainId: FallbackChainId, name: string, shared: boolean, slots: FallbackSlot[]) => Promise<void>
  refreshMemories: (scope?: MemoryScope | null) => Promise<void>
  upsertMemory: (scope: MemoryScope, kind: MemoryKind, content: string, pinned: boolean, memoryId?: MemoryId | null) => Promise<void>
  toggleMemoryPinned: (memoryId: MemoryId, pinned: boolean) => Promise<void>
  deleteMemory: (memoryId: MemoryId) => Promise<boolean>
  undoDeleteMemory: (memoryId: MemoryId) => Promise<void>

  setBackendFilter: (kind: BackendKind | null) => void
  probeAllBackends: () => Promise<void>
  guideBackend: (backendId: BackendId, action: GuideAction) => Promise<GuideResult | null>
  bindBackendCredential: (backendId: BackendId, credentialHandleId: string, redactedFingerprint: string) => Promise<void>
  setUsageWindow: (window: UsageWindow) => Promise<void>
  setUsageDimension: (dimension: UsageAttributionDimension) => Promise<void>
  refreshUsageReport: (window?: UsageWindow, dimension?: UsageAttributionDimension) => Promise<void>
  exportUsageReport: (format: UsageExportFormat) => Promise<UsageExportPayload | null>

  emergencyStopCua: () => Promise<{ ok: boolean; frozenMs?: SafeU64; error?: ProtocolError }>
  controlCuaRun: (action: CuaControlAction) => Promise<void>
  clearCuaError: () => void

  pushToast: (t: Omit<Toast, 'id'>) => number
  dismissToast: (id: number) => void
  requestConfirm: (req: ConfirmReq) => void
  clearConfirm: (succeeded?: boolean) => void
}

let toastSeq = 1
let sessionLoadToken = 0
const subRegistry: SubscriptionRegistry = {
  global: [],
  sessionSub: null,
  draftSub: null,
}

async function cleanupSubscriptions(): Promise<void> {
  const handles: StreamSubscriptionHandle[] = [
    ...subRegistry.global,
    ...(subRegistry.sessionSub ? [subRegistry.sessionSub] : []),
    ...(subRegistry.draftSub ? [subRegistry.draftSub] : []),
  ]
  subRegistry.global = []
  subRegistry.sessionSub = null
  subRegistry.draftSub = null
  await Promise.allSettled(handles.map((h) => h.unsubscribe()))
}

export const useAppStore = create<AppState>((set, get) => ({
  ...themeSlice(
    (partial) => set(partial),
    () => get().themePref,
  ),

  client: createHexClient(),
  connected: false,
  connectionError: null,
  bootstrapping: false,

  activeView: 'chat',
  sidebarWidth: SIDEBAR_DEFAULT_WIDTH,
  sidebarCollapsed: false,
  sidecarOpen: false,
  sidecarWidth: SIDECAR_DEFAULT_WIDTH,
  sidecarFullWidth: false,
  focusMode: false,
  commandPaletteOpen: false,

  browserAnnotateMode: false,
  browserDevToolsOpen: false,
  browserUrl: 'http://localhost:1420/demo-app',

  sessions: [],
  activeSessionId: null,
  sessionSearch: '',
  snapshots: {},
  liveTurns: {},
  sessionErrors: {},
  draftsBySession: {},
  attachmentsBySession: {},
  overrideBackendBySession: {},

  bots: [],
  groups: [],
  fallbackChains: [],
  memories: [],
  selectedBotId: null,
  selectedGroupId: null,
  composeDraft: null,
  composeLoading: false,
  composeError: null,
  soulPolishPreview: null,

  backends: [],
  backendFilter: null,
  probingBackends: false,
  usageWindow: 'twenty_four_hours',
  usageDimension: 'backend_model',
  usageReport: null,
  usageMicroCard: null,
  lastExport: null,

  cuaSnapshot: null,
  cuaError: null,
  cuaAnnouncement: '',

  toasts: [],
  confirmReq: null,

  setClient: async (client) => {
    await cleanupSubscriptions()
    await get().client.dispose().catch(() => {})
    sessionLoadToken += 1
    set({
      client,
      connected: false,
      connectionError: null,
      sessions: [],
      activeSessionId: null,
      snapshots: {},
      liveTurns: {},
      sessionErrors: {},
      draftsBySession: {},
      attachmentsBySession: {},
      overrideBackendBySession: {},
      bots: [],
      groups: [],
      fallbackChains: [],
      memories: [],
      backends: [],
      usageReport: null,
      usageMicroCard: null,
      cuaSnapshot: null,
      cuaError: null,
      cuaAnnouncement: '',
      composeDraft: null,
      composeError: null,
      soulPolishPreview: null,
    })
  },

  bootstrap: async () => {
    const { client } = get()
    set({ bootstrapping: true, connectionError: null })
    try {
      await cleanupSubscriptions()
      // Connection readiness probe strictly via protocol_info (no undefined events).
      await client.query({ op: 'protocol_info' })

      // Subscribe global streams with explicit unique subscriptionIds.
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
          { subscriptionId: 'sub_global_usage_micro_card' },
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
          { subscriptionId: 'sub_global_backend_status' },
        ),
        client.subscribe(
          { kind: 'cua_status', session_id: null },
          {
            onEvent: (payload) => {
              if (payload.channel === 'cua_updated') {
                set({ cuaSnapshot: payload.snapshot })
              }
            },
          },
          { subscriptionId: 'sub_global_cua_status' },
        ),
      ])
      subRegistry.global = [usageSub, backendSub, cuaSub]

      const [sessRes, botsRes, groupsRes, chainsRes, backendsRes, memRes, usageRes] = await Promise.all([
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
      ])

      const sessions = sessRes.op === 'session_list' ? sessRes.sessions : []
      const bots = botsRes.op === 'bot_list' ? botsRes.bots : []
      const groups = groupsRes.op === 'group_list' ? groupsRes.groups : []
      const fallbackChains = chainsRes.op === 'fallback_chain_list' ? chainsRes.chains : []
      const backends = backendsRes.op === 'backend_list' ? backendsRes.backends : []
      const memories = memRes.op === 'memory_list' ? memRes.entries : []
      const usageReport = usageRes.op === 'usage_report' ? usageRes.report : null

      set({
        connected: true,
        bootstrapping: false,
        sessions,
        bots,
        groups,
        fallbackChains,
        backends,
        memories,
        usageReport,
        selectedBotId: bots[0]?.bot_id ?? null,
        selectedGroupId: null,
      })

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
    await cleanupSubscriptions()
    await get().client.dispose().catch(() => {})
  },

  setActiveView: (activeView) => set({ activeView }),
  setSidebarWidth: (sidebarWidth) => set({ sidebarWidth }),
  toggleSidebar: () => set((s) => ({ sidebarCollapsed: !s.sidebarCollapsed })),
  setSidebarCollapsed: (sidebarCollapsed) => set({ sidebarCollapsed }),
  toggleBrowserSidecar: () => set((s) => ({ sidecarOpen: !s.sidecarOpen })),
  setSidecarOpen: (sidecarOpen) => set({ sidecarOpen }),
  setSidecarWidth: (sidecarWidth) => set({ sidecarWidth }),
  toggleSidecarFullWidth: () =>
    set((s) => ({
      sidecarOpen: true,
      sidecarFullWidth: !s.sidecarFullWidth,
    })),
  toggleFocusMode: () => set((s) => ({ focusMode: !s.focusMode })),
  setCommandPaletteOpen: (commandPaletteOpen) => set({ commandPaletteOpen }),
  toggleBrowserAnnotateMode: () =>
    set((s) => ({
      sidecarOpen: true,
      browserAnnotateMode: !s.browserAnnotateMode,
    })),
  setBrowserAnnotateMode: (browserAnnotateMode) => set({ browserAnnotateMode }),
  toggleBrowserDevTools: () =>
    set((s) => ({
      sidecarOpen: true,
      browserDevToolsOpen: !s.browserDevToolsOpen,
    })),
  setBrowserUrl: (browserUrl) => set({ browserUrl }),

  setSessionSearch: (sessionSearch) => set({ sessionSearch }),

  selectSession: async (sessionId) => {
    const token = ++sessionLoadToken
    set({ activeSessionId: sessionId })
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
        set((s) => ({
          snapshots: { ...s.snapshots, [sessionId]: snap },
          cuaSnapshot: snap.active_cua ?? s.cuaSnapshot,
        }))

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
          {
            subscriptionId: `sub_session_${sessionId}`,
            sinceSeq: snap.head_seq,
          },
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

  createNewSession: async (target, workspace = { kind: 'unbound' }, title) => {
    const { client, bots } = get()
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
      })
      if (res.op === 'session_created') {
        const session = res.session
        set((s) => ({
          sessions: [session, ...s.sessions.filter((x) => x.session_id !== session.session_id)],
          activeView: 'chat',
        }))
        await get().selectSession(session.session_id)
        return session
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
      return null
    }
  },

  setSessionDraft: (sessionId, text) =>
    set((s) => ({
      draftsBySession: { ...s.draftsBySession, [sessionId]: text },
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

  bindWorkspace: async (sessionId, workspace) => {
    const { client, snapshots } = get()
    const current = snapshots[sessionId]?.summary.workspace
    const op = current && current.kind !== 'unbound' ? 'switch_workspace' : 'bind_workspace'
    try {
      const res = await client.command({ op, session_id: sessionId, workspace })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
    }
  },

  sendMessage: async (sessionId, explicitText, mentions = []) => {
    const state = get()
    const text = (explicitText ?? state.draftsBySession[sessionId] ?? '').trim()
    const attachments = state.attachmentsBySession[sessionId] ?? []
    if (!text && attachments.length === 0) return

    const override = state.overrideBackendBySession[sessionId]
    // Clear draft & attachments optimistically for this session only.
    set((s) => ({
      draftsBySession: { ...s.draftsBySession, [sessionId]: '' },
      attachmentsBySession: { ...s.attachmentsBySession, [sessionId]: [] },
      sessionErrors: { ...s.sessionErrors, [sessionId]: null },
    }))

    try {
      const res = await state.client.command({
        op: 'send_message',
        session_id: sessionId,
        text,
        attachments,
        mentions,
        override_backend_id: override?.backend_id ?? null,
        override_model_id: override?.model_id ?? null,
      })
      if (res.op === 'message_accepted') {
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
      // Restore draft on send failure so user never loses text.
      const error = normalizeProtocolError(err)
      set((s) => ({
        draftsBySession: { ...s.draftsBySession, [sessionId]: text },
        attachmentsBySession: { ...s.attachmentsBySession, [sessionId]: attachments },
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
          [sessionId]: { backend_id: backendId, model_id: modelId },
        },
      }))
    } catch (err) {
      const error = normalizeProtocolError(err)
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
        if (snap && !snap.entries.some((e) => e.seq === delta.seq)) {
          nextSnapshots[sessionId] = {
            ...snap,
            head_seq: Math.max(snap.head_seq, delta.seq),
            entries: [
              ...snap.entries,
              {
                seq: delta.seq,
                session_id: sessionId,
                timestamp_ms: delta.trace.timestamp_ms,
                kind: { kind: 'switchover_notice', trace: delta.trace },
              },
            ],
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
          .client.query({ op: 'load_session', session_id: sessionId, since_seq: null, limit: null })
          .then((res) => {
            if (res.op === 'session_loaded' && get().activeSessionId === sessionId) {
              set((s) => ({
                snapshots: { ...s.snapshots, [sessionId]: res.snapshot },
                sessions: s.sessions.map((x) => (x.session_id === sessionId ? res.snapshot.summary : x)),
              }))
            }
          })
          .catch(() => {})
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
    set({ composeLoading: true, composeError: null })

    if (subRegistry.draftSub) {
      await subRegistry.draftSub.unsubscribe().catch(() => {})
      subRegistry.draftSub = null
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
        subRegistry.draftSub = await client.subscribe(
          { kind: 'compose_draft', draft_id: draftId },
          {
            onEvent: (payload) => {
              if (payload.channel !== 'compose_draft') return
              const ev = payload.event
              if (ev.kind === 'draft_delta') {
                set({ composeDraft: ev.partial, composeLoading: true })
              } else if (ev.kind === 'draft_ready') {
                set({ composeDraft: ev.draft, composeLoading: false })
              } else if (ev.kind === 'draft_failed') {
                set({ composeError: ev.error, composeLoading: false })
              }
            },
            onError: (error) => set({ composeError: error, composeLoading: false }),
          },
          { subscriptionId: `sub_draft_${draftId}` },
        )
      }
    } catch (err) {
      set({ composeLoading: false, composeError: normalizeProtocolError(err) })
    }
  },

  updateComposeDraft: (composeDraft) => set({ composeDraft }),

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
        }
        const [botsRes, groupsRes, chainsRes, sessRes] = await Promise.all([
          client.query({ op: 'list_bots' }),
          client.query({ op: 'list_groups' }),
          client.query({ op: 'list_fallback_chains' }),
          client.query({ op: 'list_sessions', search: null, limit: 100 }),
        ])
        set({
          composeDraft: null,
          composeLoading: false,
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
        set({ bots: botsRes.bots, soulPolishPreview: null })
      }
      return true
    } catch (err) {
      const error = normalizeProtocolError(err)
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
        set((s) => ({
          groups: s.groups.map((g) => (g.group_id === groupId ? res.group : g)),
        }))
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
        set((s) => ({
          fallbackChains: s.fallbackChains.map((c) => (c.chain_id === res.chain.chain_id ? res.chain : c)),
        }))
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
    }
  },

  setBackendFilter: (backendFilter) => set({ backendFilter }),

  probeAllBackends: async () => {
    set({ probingBackends: true })
    try {
      const res = await get().client.command({
        op: 'probe_all_backends',
        include_login_shell_path: true,
      })
      if (res.op === 'backends_probed') {
        set({ backends: res.backends, probingBackends: false })
      } else {
        set({ probingBackends: false })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      set({ probingBackends: false })
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
    }
  },

  guideBackend: async (backendId, action) => {
    try {
      const res = await get().client.command({ op: 'guide_backend', backend_id: backendId, action })
      if (res.op === 'backend_guide_result') {
        const listRes = await get().client.query({ op: 'list_backends', kind_filter: null })
        if (listRes.op === 'backend_list') {
          set({ backends: listRes.backends })
        }
        return res.result
      }
      return null
    } catch (err) {
      const error = normalizeProtocolError(err)
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
      return null
    }
  },

  bindBackendCredential: async (backendId, credentialHandleId, redactedFingerprint) => {
    try {
      await get().client.command({
        op: 'bind_backend_credential',
        backend_id: backendId,
        credential_handle_id: credentialHandleId,
        redacted_fingerprint: redactedFingerprint,
      })
      const listRes = await get().client.query({ op: 'list_backends', kind_filter: null })
      if (listRes.op === 'backend_list') {
        set({ backends: listRes.backends })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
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
      get().pushToast({ tone: 'err', text: error.message, code: error.code })
      return null
    }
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
        set((s) => ({
          cuaError: null,
          cuaSnapshot: s.cuaSnapshot
            ? { ...s.cuaSnapshot, state: res.ack.state }
            : s.cuaSnapshot,
          cuaAnnouncement: `CUA frozen in ${res.ack.frozen_within_ms}ms`,
        }))
        return { ok: true, frozenMs: res.ack.frozen_within_ms }
      }
      return { ok: false }
    } catch (err) {
      // Fail-closed: NEVER optimistically transition cuaSnapshot.state to paused/aborted on error!
      const error = normalizeProtocolError(err)
      set({
        cuaError: error,
        cuaAnnouncement: `Emergency stop rejected: ${error.message}`,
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
        set({ cuaSnapshot: res.snapshot })
      }
    } catch (err) {
      const error = normalizeProtocolError(err)
      set({ cuaError: error })
    }
  },

  clearCuaError: () => set({ cuaError: null }),

  pushToast: (t) => {
    const id = toastSeq++
    set((s) => ({ toasts: [...s.toasts.slice(-4), { ...t, id }] }))
    return id
  },

  dismissToast: (id) => set((s) => ({ toasts: s.toasts.filter((x) => x.id !== id) })),

  requestConfirm: (confirmReq) => set({ confirmReq }),
  clearConfirm: () => set({ confirmReq: null }),
}))

export const useUiStore = useAppStore
export { MEMORY_UNDO_WINDOW_MS }
