// V413-UI Comprehensive Regression Suite (V412 §2 + §3 + §4 + §5 Track 2 + §6 Track 1)
// Covers:
// - INV-V412-SEC2-02: First-class `[cause=<token>]` rendering on StructuredErrorCard (zh-CN, en, ja)
// - INV-V412-SEC3-01..10: Streaming re-attach TTFT preservation, bounded LRU, Scenario A/B, Resync, Dock, Multi-bot
// - INV-V412-SEC4-01..07, 11..12: Pure-TS SHA-256 without crypto.subtle, two-phase hydration & retry,
//   loading indicator, <8 row normal-flow, >=8 row bottom guard + blank circuit breaker, TauriTransport validation
// - INV-V412-SEC5-08..14: Effective permission resolution, 7-locale context-aware policy guidance, prop drilling
// - INV-V412-SEC6-01..08: PtyDrawer manual size policy persistence, rollback, ResizeObserver immunity, Auto button
import { act, type ReactElement } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  ActiveRunEntry,
  CanonicalSessionSnapshot,
  CommandRequest,
  CommandResponse,
  PtySessionSummary,
  QueryRequest,
  QueryResponse,
  SessionId,
  SessionPermissionMode,
  SessionSummary,
  StreamDeltaEvent,
  StreamTopic,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import { TooltipProvider } from '@/components/ui/tooltip'
import { StructuredErrorCard } from '@/components/chat/StructuredErrorCard'
import {
  CHAT_VIRTUALIZE_CHAR_THRESHOLD,
  CHAT_VIRTUALIZE_MIN_ROWS_FOR_CHAR_BUDGET,
  CHAT_VIRTUALIZE_THRESHOLD,
  ChatMessageList,
} from '@/components/chat/ChatMessageList'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { ChatView } from '@/components/views/ChatView'
import { SidebarFooterDock } from '@/components/shell/SidebarFooterDock'
import { PtyDrawer } from '@/components/shell/PtyDrawer'
import {
  getPtySizePolicy,
  prunePtySizePolicies,
  resetAllPtySizePolicies,
  setPtyManualDimensions,
} from '@/components/shell/ptySizePolicy'
import { sha256Hex } from '@/lib/sha256'
import { resolveEffectivePermissionMode } from '@/lib/effectivePermission'
import {
  localizeAssistantRejectionText,
  matchSystemRejectionMessage,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import { loadFullSessionSnapshot } from '@/stores/sessionSnapshotLoader'
import { OBSERVED_TTFT_LRU_CAP } from '@/stores/composerQueueSlice'
import { TauriTransport } from '@/transport/tauriTransport'
import type { HexClient, StreamHandlers, StreamSubscriptionHandle } from '@/transport'
import { useAppStore } from '@/store'

// Mock xterm & fit addon so PtyDrawer xterm lifecycle is deterministically inspectable in HappyDOM.
const xtermMocks = vi.hoisted(() => {
  const fitSpy = vi.fn()
  const resizeSpy = vi.fn()
  const instances: Array<{
    cols: number
    rows: number
    resize: (cols: number, rows: number) => void
    fitCount: number
  }> = []
  return { fitSpy, resizeSpy, instances }
})

vi.mock('@xterm/xterm', () => {
  class MockTerminal {
    cols = 92
    rows = 7
    options: Record<string, unknown> = {}
    buffer = { active: { getLine: () => undefined } }
    fitCount = 0
    constructor() {
      xtermMocks.instances.push(this)
    }
    loadAddon(addon: { _attach?: (term: MockTerminal) => void }) {
      addon._attach?.(this)
    }
    open(_el: HTMLElement) {}
    write(_s: string) {}
    reset() {}
    dispose() {}
    refresh(_s: number, _e: number) {}
    resize(cols: number, rows: number) {
      this.cols = cols
      this.rows = rows
      xtermMocks.resizeSpy(cols, rows)
    }
    onData(_cb: (data: string) => void) {
      return { dispose: () => {} }
    }
    registerLinkProvider(_p: unknown) {
      return { dispose: () => {} }
    }
  }
  return { Terminal: MockTerminal }
})

vi.mock('@xterm/addon-fit', () => {
  class MockFitAddon {
    private term: { cols: number; rows: number; fitCount: number } | null = null
    _attach(term: { cols: number; rows: number; fitCount: number }) {
      this.term = term
    }
    fit() {
      xtermMocks.fitSpy()
      if (this.term) {
        this.term.fitCount += 1
        this.term.cols = 92
        this.term.rows = 7
      }
    }
  }
  return { FitAddon: MockFitAddon }
})

vi.mock('@xterm/xterm/css/xterm.css', () => ({}))

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ALL_LOCALES = {
  en: enLocale,
  es: esLocale,
  fr: frLocale,
  ja: jaLocale,
  pt: ptLocale,
  'zh-CN': zhCnLocale,
  'zh-TW': zhTwLocale,
} as const

type LocaleCode = keyof typeof ALL_LOCALES
const LATIN_LOCALES: readonly LocaleCode[] = ['en', 'es', 'fr', 'pt']
const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized|SharedCheckout|QuotaReserveGate)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
const SAFARI_WKWEBVIEW_UA =
  'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)'

function flattenKeys(obj: unknown, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  if (!obj || typeof obj !== 'object') return out
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    const next = prefix ? `${prefix}.${k}` : k
    if (typeof v === 'string') out[next] = v
    else if (v && typeof v === 'object') Object.assign(out, flattenKeys(v, next))
  }
  return out
}

function makeSummary(
  sessionId: SessionId,
  overrides: Partial<SessionSummary> = {},
): SessionSummary {
  const now = Date.now()
  return {
    session_id: sessionId,
    host_id: { kind: 'local_host' },
    title: `Session ${sessionId}`,
    target: { kind: 'direct_bot', bot_id: 'bot-architect' },
    workspace: { kind: 'unbound' },
    last_seq: 0,
    permission_mode: 'workspace_auto',
    created_at_ms: now - 10_000,
    updated_at_ms: now,
    pinned: false,
    archived: false,
    is_running: false,
    ...overrides,
  }
}

function makeSnapshot(
  sessionId: SessionId,
  entries: TimelineEntry[],
  overrides: Partial<CanonicalSessionSnapshot> = {},
): CanonicalSessionSnapshot {
  const headSeq = entries.length > 0 ? entries[entries.length - 1].seq : 0
  return {
    summary: makeSummary(sessionId, overrides.summary),
    entries,
    from_seq: entries.length > 0 ? entries[0].seq : 0,
    head_seq: headSeq,
    truncated: false,
    active_turns: [],
    proposed_plans: [],
    ...overrides,
  }
}

function makeSubHandle(topic: StreamTopic, id: string): StreamSubscriptionHandle {
  return {
    subscriptionId: id,
    topic,
    getCurrentSubscriptionId: () => id,
    getLastSeq: () => 0,
    unsubscribe: async () => {},
  }
}

function makeMockClient(handlers: {
  query: (req: QueryRequest) => Promise<QueryResponse>
  command?: (req: CommandRequest) => Promise<CommandResponse>
  subscribe?: (
    topic: StreamTopic,
    h: StreamHandlers,
  ) => Promise<StreamSubscriptionHandle>
}): {
  client: HexClient
  triggerResync: () => Promise<void>
} {
  let resyncHandler: ((notice: { reason: string; daemonInstanceEpoch?: number | null }) => void | Promise<void>) | null = null
  const client: HexClient = {
    mode: 'demo',
    query: handlers.query,
    command:
      handlers.command ??
      (async () => ({ op: 'pong', server_time_ms: Date.now() }) as unknown as CommandResponse),
    subscribe:
      handlers.subscribe ??
      (async (topic) => makeSubHandle(topic, 'sub-mock')),
    unsubscribe: async () => {},
    pickAndBindWorkspace: async () => ({ status: 'cancelled' }),
    setResyncHandler: (fn) => {
      resyncHandler = fn as typeof resyncHandler
    },
    setHostErrorHandler: () => {},
    setHostCommandAckHandler: () => {},
    setWorkspaceBoundHandler: () => {},
    getDaemonInstanceEpoch: () => 1,
    dispose: async () => {},
  }
  return {
    client,
    triggerResync: async () => {
      await resyncHandler?.({ reason: 'test_resync', daemonInstanceEpoch: 1 })
    },
  }
}

let container: HTMLDivElement | null = null
let root: Root | null = null

async function mountNode(element: ReactElement): Promise<HTMLDivElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider>{element}</TooltipProvider>)
  })
  return container
}

beforeEach(async () => {
  resetAllPtySizePolicies()
  xtermMocks.fitSpy.mockClear()
  xtermMocks.resizeSpy.mockClear()
  xtermMocks.instances.length = 0
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
  })
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = null
  resetAllPtySizePolicies()
  vi.useRealTimers()
  vi.restoreAllMocks()
})

// ═══════════════════════════════════════════════════════════════════════════
// 1. V412 §2 (INV-V412-SEC2-02): First-class [cause=<token>] rendering
// ═══════════════════════════════════════════════════════════════════════════
describe('V412 §2 (INV-V412-SEC2-02): First-class [cause=<token>] rendering on StructuredErrorCard', () => {
  it('renders [cause=<token>] both in independent [data-inline-error-cause] and inline on [data-inline-error-code] across zh-CN, en, ja, and preserves exact output when absent', async () => {
    const locales: readonly LocaleCode[] = ['zh-CN', 'en', 'ja']
    for (const locale of locales) {
      await act(async () => {
        await i18n.changeLanguage(locale)
      })
      const codeLabel = ALL_LOCALES[locale].common.errorCodeLabel

      // Case A: Modified workspace failure with embedded newline + [cause=acp_stop:refusal]
      const rawWithCause =
        'Turn failed after modifying workspace files (2): blue.txt, red.txt [cause=acp_stop:refusal]'
      const modelWithCause = parseStructuredChatError({
        code: 'policy_hard_refusal',
        message: rawWithCause,
        details: rawWithCause,
      })
      const el = await mountNode(<StructuredErrorCard model={modelWithCause} onAction={() => {}} />)
      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-structured-error-details-trigger]')!.click()
      })
      const codeEl = el.querySelector<HTMLElement>('[data-inline-error-code]')!
      const causeEl = el.querySelector<HTMLElement>('[data-inline-error-cause]')!
      expect(codeEl, `${locale} code row`).not.toBeNull()
      expect(causeEl, `${locale} cause row`).not.toBeNull()
      expect(codeEl.textContent).toBe(
        `${codeLabel}: policy_hard_refusal · [cause=acp_stop:refusal]`,
      )
      expect(causeEl.textContent).toBe('[cause=acp_stop:refusal]')
      const detailPre = el.querySelector<HTMLElement>('[data-inline-error-details] .whitespace-pre-wrap')
      expect(detailPre?.textContent).toContain('blue.txt, red.txt')
      expect(detailPre?.textContent).not.toContain('[cause=acp_stop:refusal]')

      // Case B: Pure refusal WITHOUT [cause=...] preserves exact existing output
      const modelNoCause = parseStructuredChatError({
        code: 'policy_hard_refusal',
        message: 'The current permissions do not allow this operation.',
        details: null,
      })
      const el2 = await mountNode(<StructuredErrorCard model={modelNoCause} onAction={() => {}} />)
      await act(async () => {
        el2.querySelector<HTMLButtonElement>('[data-structured-error-details-trigger]')!.click()
      })
      expect(el2.querySelector('[data-inline-error-code]')?.textContent).toBe(
        `${codeLabel}: policy_hard_refusal`,
      )
      expect(el2.querySelector('[data-inline-error-cause]')).toBeNull()
    }
  })
})

// ═══════════════════════════════════════════════════════════════════════════
// 2. V412 §3 (INV-V412-SEC3-01..10): Streaming Re-Attach TTFT Fidelity
// ═══════════════════════════════════════════════════════════════════════════
describe('V412 §3 (INV-V412-SEC3-01..10): Streaming Re-Attach TTFT Preservation & Honest Zero-Fabrication', () => {
  it('INV-V412-SEC3-01, 02, 05, 07, 08, 09: preserves 9651ms across cross-session switch, fast 25ms replay, resync, TurnCompleted tail, multi-bot isolation, bounded LRU, and ignores empty/reasoning deltas', async () => {
    const sidLecture = 'sess-lecture-v413'
    const sidIdle = 'sess-idle-v413'
    const turnA = 'turn-bot-a'
    const turnB = 'turn-bot-b'
    let nowVal = 1_700_000_000_000
    const nowSpy = vi.spyOn(Date, 'now').mockImplementation(() => nowVal)

    let activeLectureSub: StreamHandlers | null = null
    let lectureRunning = true

    const { client, triggerResync } = makeMockClient({
      query: async (req) => {
        if (req.op === 'load_session') {
          const isLect = req.session_id === sidLecture
          return {
            op: 'session_loaded',
            snapshot: makeSnapshot(req.session_id, [], {
              summary: makeSummary(req.session_id, { is_running: isLect && lectureRunning }),
              active_turns:
                isLect && lectureRunning
                  ? [
                      {
                        turn_id: turnA,
                        bot_id: 'bot-a',
                        attempt_epoch: 1,
                        backend_id: 'codex',
                        model_id: 'gpt-5',
                        started_at_ms: nowVal - 120_000,
                      } as unknown as CanonicalSessionSnapshot['active_turns'][number],
                    ]
                  : [],
            }),
          }
        }
        if (req.op === 'list_sessions') return { op: 'session_list', sessions: [makeSummary(sidLecture), makeSummary(sidIdle)] }
        if (req.op === 'list_bound_workspaces') return { op: 'bound_workspaces', workspaces: [] }
        if (req.op === 'list_backends') return { op: 'backend_list', backends: [] }
        if (req.op === 'list_bots') return { op: 'bot_list', bots: [] }
        if (req.op === 'list_fallback_chains') return { op: 'fallback_chain_list', chains: [] }
        if (req.op === 'debug_log_status') return { op: 'debug_log_status', status: { enabled: false, total_bytes: 0, global_bytes: 0, max_bytes: 0, workspaces: [] } }
        if (req.op === 'cua_global_snapshot') return { op: 'cua_global_snapshot', snapshot: { instance_epoch: 1, active_run_count: 0, active_runs: [] } }
        return { op: 'session_list', sessions: [] } as unknown as QueryResponse
      },
      subscribe: async (topic, h) => {
        if (topic.kind === 'session_timeline' && topic.session_id === sidLecture) {
          activeLectureSub = h
        }
        return makeSubHandle(topic, `sub-${Math.random()}`)
      },
    })

    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      sessions: [makeSummary(sidLecture, { is_running: false }), makeSummary(sidIdle)],
      activeRuns: [],
    })

    // 1. Live turn dispatched in this window: measure real 9651ms TTFT
    lectureRunning = false
    await useAppStore.getState().selectSession(sidLecture)
    useAppStore.getState().registerDispatchedTurns(sidLecture, [turnA, turnB])

    let emitSeq = 0
    const emit = (delta: StreamDeltaEvent) => {
      emitSeq += 1
      activeLectureSub?.onEvent({ channel: 'session_delta', delta }, emitSeq)
    }

    emit({
      kind: 'turn_started',
      session_id: sidLecture,
      turn_id: turnA,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-5',
      seq: 1,
      timestamp_ms: nowVal,
    })
    // Empty text_delta and reasoning_delta must NEVER latch TTFT (INV-V412-SEC3-09)
    nowVal += 500
    emit({
      kind: 'reasoning_delta',
      session_id: sidLecture,
      turn_id: turnA,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      seq: 2,
      delta: 'thinking...',
      elapsed_ms: 500,
    })
    emit({
      kind: 'text_delta',
      session_id: sidLecture,
      turn_id: turnA,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      seq: 3,
      delta: '',
    })
    expect(useAppStore.getState().liveTurnsBySession[sidLecture]?.[turnA]?.ttft_ms).toBeNull()

    // First non-empty text_delta at +9651ms total
    nowVal += 9151
    emit({
      kind: 'text_delta',
      session_id: sidLecture,
      turn_id: turnA,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      seq: 4,
      delta: 'Section 1',
    })
    expect(useAppStore.getState().liveTurnsBySession[sidLecture]?.[turnA]?.ttft_ms).toBe(9651)
    expect(useAppStore.getState().getObservedTurnTtft(turnA, 1)).toBe(9651)

    // Multi-bot isolation (INV-V412-SEC3-08): Bot B has independent TTFT
    emit({
      kind: 'turn_started',
      session_id: sidLecture,
      turn_id: turnB,
      bot_id: 'bot-b',
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-5',
      seq: 5,
      timestamp_ms: nowVal,
    })
    nowVal += 1200
    emit({
      kind: 'text_delta',
      session_id: sidLecture,
      turn_id: turnB,
      bot_id: 'bot-b',
      attempt_epoch: 1,
      seq: 6,
      delta: 'Bot B reply',
    })
    expect(useAppStore.getState().liveTurnsBySession[sidLecture]?.[turnB]?.ttft_ms).toBe(1200)
    expect(useAppStore.getState().getObservedTurnTtft(turnA, 1)).toBe(9651)
    expect(useAppStore.getState().getObservedTurnTtft(turnA, 2)).toBeNull()

    // 2. Switch to idle-desk, wait 122.6s, switch back to lecture (Scenario A)
    lectureRunning = true
    await useAppStore.getState().selectSession(sidIdle)
    expect(useAppStore.getState().liveTurns[sidLecture]).toBeUndefined()
    expect(useAppStore.getState().getObservedTurnTtft(turnA, 1)).toBe(9651)

    nowVal += 122_639
    await useAppStore.getState().selectSession(sidLecture)

    // Daemon replays TurnStarted + TextDelta only 25ms apart
    emit({
      kind: 'turn_started',
      session_id: sidLecture,
      turn_id: turnA,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-5',
      seq: 1,
      timestamp_ms: nowVal - 122_639,
    })
    const reattachedSlot = useAppStore.getState().liveTurnsBySession[sidLecture]?.[turnA]
    expect(reattachedSlot?.started_at_local_ms).toBeNull()
    expect(reattachedSlot?.ttft_ms).toBe(9651)

    nowVal += 25
    emit({
      kind: 'text_delta',
      session_id: sidLecture,
      turn_id: turnA,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      seq: 4,
      delta: 'Section 1 replayed',
    })
    expect(useAppStore.getState().liveTurnsBySession[sidLecture]?.[turnA]?.ttft_ms).toBe(9651)

    // 3. Resync immunity (INV-V412-SEC3-05)
    await triggerResync()
    expect(useAppStore.getState().getObservedTurnTtft(turnA, 1)).toBe(9651)
    emit({
      kind: 'turn_started',
      session_id: sidLecture,
      turn_id: turnA,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-5',
      seq: 1,
      timestamp_ms: nowVal - 122_664,
    })
    nowVal += 18
    emit({
      kind: 'text_delta',
      session_id: sidLecture,
      turn_id: turnA,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      seq: 4,
      delta: 'Section 1 after resync',
    })
    expect(useAppStore.getState().liveTurnsBySession[sidLecture]?.[turnA]?.ttft_ms).toBe(9651)

    // 4. TurnCompleted tail preservation (INV-V412-SEC3-07)
    emit({
      kind: 'turn_completed',
      session_id: sidLecture,
      turn_id: turnA,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      seq: 9,
      committed_seq: 99,
      active_generation_ms: 150_000,
      output_tokens: 4000,
      live_tok_per_sec: 42.5,
    })
    expect(useAppStore.getState().lastCompletedRate?.ttftMs).toBe(9651)

    // 5. Bounded LRU <= 256 & cleared on resetComposerQueueTransient (INV-V412-SEC3-02)
    for (let i = 0; i < OBSERVED_TTFT_LRU_CAP + 20; i += 1) {
      useAppStore.getState().recordObservedTurnTtft(`lru-turn-${i}`, 1, 100 + i)
    }
    expect(useAppStore.getState().getObservedTurnTtft('lru-turn-0', 1)).toBeNull()
    expect(useAppStore.getState().getObservedTurnTtft(`lru-turn-${OBSERVED_TTFT_LRU_CAP + 19}`, 1)).toBe(
      100 + OBSERVED_TTFT_LRU_CAP + 19,
    )
    useAppStore.getState().resetComposerQueueTransient()
    expect(useAppStore.getState().getObservedTurnTtft(`lru-turn-${OBSERVED_TTFT_LRU_CAP + 19}`, 1)).toBeNull()
    nowSpy.mockRestore()
  })

  it('INV-V412-SEC3-03, 04, 06, 10: Scenario B cold join never fabricates 25ms without daemon ttft_ms, hydrates authoritative delta.ttft_ms, and SidebarFooterDock preserves 9651ms on another workspace', async () => {
    const sidCold = 'sess-cold-join'
    const sidOther = 'sess-other-ws'
    const turnNoMeta = 'turn-cold-nometa'
    const turnAuth = 'turn-cold-auth'
    let nowVal = 1_700_100_000_000
    const nowSpy = vi.spyOn(Date, 'now').mockImplementation(() => nowVal)

    let subHandler: StreamHandlers | null = null
    const { client } = makeMockClient({
      query: async (req) => {
        if (req.op === 'load_session') {
          return {
            op: 'session_loaded',
            snapshot: makeSnapshot(req.session_id, [], {
              summary: makeSummary(req.session_id, { is_running: req.session_id === sidCold }),
              active_turns:
                req.session_id === sidCold
                  ? [
                      {
                        turn_id: turnNoMeta,
                        bot_id: 'bot-a',
                        attempt_epoch: 1,
                        backend_id: 'codex',
                        model_id: 'gpt-5',
                        started_at_ms: nowVal - 60_000,
                      } as unknown as CanonicalSessionSnapshot['active_turns'][number],
                      {
                        turn_id: turnAuth,
                        bot_id: 'bot-b',
                        attempt_epoch: 1,
                        backend_id: 'codex',
                        model_id: 'gpt-5',
                        started_at_ms: nowVal - 60_000,
                      } as unknown as CanonicalSessionSnapshot['active_turns'][number],
                    ]
                  : [],
            }),
          }
        }
        return { op: 'session_list', sessions: [] } as unknown as QueryResponse
      },
      subscribe: async (topic, h) => {
        if (topic.kind === 'session_timeline' && topic.session_id === sidCold) subHandler = h
        return makeSubHandle(topic, 'sub-cold')
      },
    })

    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      sessions: [makeSummary(sidCold, { is_running: true }), makeSummary(sidOther)],
      activeRuns: [],
      usageMicroCard: null,
      lastCompletedRate: null,
    })

    await useAppStore.getState().selectSession(sidCold)
    let coldEmitSeq = 0
    const emit = (delta: StreamDeltaEvent) => {
      coldEmitSeq += 1
      subHandler?.onEvent({ channel: 'session_delta', delta }, coldEmitSeq)
    }

    // Scenario B without daemon ttft_ms -> MUST stay null (zero fabrication!)
    emit({
      kind: 'turn_started',
      session_id: sidCold,
      turn_id: turnNoMeta,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-5',
      seq: 1,
      timestamp_ms: nowVal - 60_000,
    })
    nowVal += 25
    emit({
      kind: 'text_delta',
      session_id: sidCold,
      turn_id: turnNoMeta,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      seq: 2,
      delta: 'replayed fast chunk',
    })
    const coldSlot = useAppStore.getState().liveTurnsBySession[sidCold]?.[turnNoMeta]
    expect(coldSlot?.started_at_local_ms).toBeNull()
    expect(coldSlot?.ttft_ms).toBeNull()

    // TurnCompleted must NOT poison lastCompletedRate with 25ms
    emit({
      kind: 'turn_completed',
      session_id: sidCold,
      turn_id: turnNoMeta,
      bot_id: 'bot-a',
      attempt_epoch: 1,
      seq: 3,
      committed_seq: 10,
      active_generation_ms: 60_000,
      output_tokens: 1000,
      live_tok_per_sec: 30,
    })
    expect(useAppStore.getState().lastCompletedRate?.ttftMs).toBeNull()

    // Scenario B WITH daemon-authoritative ttft_ms = 9651 on first non-empty text_delta
    emit({
      kind: 'turn_started',
      session_id: sidCold,
      turn_id: turnAuth,
      bot_id: 'bot-b',
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-5',
      seq: 1,
      timestamp_ms: nowVal - 60_000,
    })
    nowVal += 18
    emit({
      kind: 'text_delta',
      session_id: sidCold,
      turn_id: turnAuth,
      bot_id: 'bot-b',
      attempt_epoch: 1,
      seq: 2,
      delta: 'authoritative first token',
      ttft_ms: 9651,
    })
    emit({
      kind: 'text_delta',
      session_id: sidCold,
      turn_id: turnAuth,
      bot_id: 'bot-b',
      attempt_epoch: 1,
      seq: 3,
      delta: ' second token without ttft',
    })
    expect(useAppStore.getState().liveTurnsBySession[sidCold]?.[turnAuth]?.ttft_ms).toBe(9651)

    // Switch to another workspace (streamingTurns becomes empty); SidebarFooterDock falls back to ActiveRunEntry.ttft_ms / cache
    await useAppStore.getState().selectSession(sidOther)
    const bgRun: ActiveRunEntry = {
      session_id: sidCold,
      turn_id: turnAuth,
      bot_id: 'bot-b',
      session_title: 'Lecture',
      phase: 'streaming',
      started_at_ms: nowVal - 60_000,
      updated_at_ms: nowVal,
      ttft_ms: null,
    }
    useAppStore.setState({
      activeRuns: [bgRun],
      usageMicroCard: null,
      lastCompletedRate: null,
    })

    const el = await mountNode(<SidebarFooterDock collapsed={false} />)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-footer-quota-btn]')?.click()
    })
    const popoverText = document.body.textContent ?? ''
    expect(popoverText).toContain('9651ms')
    expect(popoverText).not.toContain('25ms')
    expect(popoverText).not.toContain('18ms')
    nowSpy.mockRestore()
  })
})

// ═══════════════════════════════════════════════════════════════════════════
// 3. V412 §4 (INV-V412-SEC4-01..07, 11..12): SHA-256, Hydration, Virtuoso & Validation
// ═══════════════════════════════════════════════════════════════════════════
describe('V412 §4 (INV-V412-SEC4-01..07, 11..12): Pure-TS SHA-256, Two-Phase Hydration, Retry, Normal-Flow <8 & Blank Breaker', () => {
  it('INV-V412-SEC4-01: pure-TS sha256Hex matches FIPS 180-4 vectors and rejects tampered chunks even with crypto deleted & isSecureContext=false', async () => {
    const enc = new TextEncoder()
    const origCryptoDesc = Object.getOwnPropertyDescriptor(globalThis, 'crypto')
    const origSecureDesc = Object.getOwnPropertyDescriptor(window, 'isSecureContext')
    Object.defineProperty(globalThis, 'crypto', { configurable: true, value: undefined })
    Object.defineProperty(window, 'isSecureContext', { configurable: true, value: false })

    try {
      // Standard NIST FIPS 180-4 vectors
      expect(sha256Hex(new Uint8Array(0))).toBe(
        'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
      )
      expect(sha256Hex(enc.encode('abc'))).toBe(
        'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad',
      )
      expect(
        sha256Hex(enc.encode('abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq')),
      ).toBe('248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1')

      // 64 KiB+ CJK UTF-8 payload
      const cjkPrefix = '光学课程讲义第1节'.repeat(1200)
      const cjkTail = '光学课程讲义第20节结论'.repeat(1500)
      const fullText = cjkPrefix + cjkTail
      const fullBytes = enc.encode(fullText)
      expect(fullBytes.length).toBeGreaterThan(65_536)
      const expectedSha = sha256Hex(fullBytes)
      expect(expectedSha).toMatch(/^[0-9a-f]{64}$/)

      // Tampered chunk MUST be rejected (zero silent bypass when crypto.subtle is absent!)
      const tamperedTail = cjkTail.replace('结论', '篡改')
      const sid = 'sess-tampered'
      const errorsRecorded: Record<number, { code: string }> = {}
      const { client } = makeMockClient({
        query: async (req) => {
          if (req.op === 'load_session') {
            return {
              op: 'session_loaded',
              snapshot: makeSnapshot(sid, [
                {
                  seq: 1,
                  session_id: sid,
                  timestamp_ms: 1,
                  kind: {
                    kind: 'assistant_message',
                    turn_id: 't1',
                    attempt_epoch: 1,
                    bot_id: 'bot-architect',
                    backend_id: 'codex',
                    model_id: 'gpt-5',
                    text: cjkPrefix,
                    tool_receipts: [],
                    full_text_bytes: fullBytes.length,
                    full_text_sha256: expectedSha,
                  },
                },
              ]),
            }
          }
          if (req.op === 'read_timeline_entry_text_chunk') {
            const tailBytes = enc.encode(tamperedTail)
            const relOff = req.offset - enc.encode(cjkPrefix).length
            const slice = tailBytes.slice(relOff, relOff + req.max_bytes)
            const dec = new TextDecoder().decode(slice)
            const endOff = req.offset + enc.encode(dec).length
            const done = endOff >= fullBytes.length
            return {
              op: 'timeline_entry_text_chunk',
              session_id: sid,
              seq: 1,
              offset: req.offset,
              total_bytes: fullBytes.length,
              text_chunk: dec,
              content_sha256: expectedSha,
              done,
              next_offset: done ? null : endOff,
            }
          }
          throw new Error(`Unexpected op ${req.op}`)
        },
      })

      const snap = await loadFullSessionSnapshot(client, sid, {
        onHydrationErrors: (errs) => Object.assign(errorsRecorded, errs),
      })
      const msg = snap?.entries[0]?.kind
      expect(msg?.kind === 'assistant_message' ? msg.text : '').toBe(cjkPrefix)
      expect(errorsRecorded[1]?.code).toBe('sha256_mismatch')
    } finally {
      if (origCryptoDesc) Object.defineProperty(globalThis, 'crypto', origCryptoDesc)
      if (origSecureDesc) Object.defineProperty(window, 'isSecureContext', origSecureDesc)
    }
  })

  it('INV-V412-SEC4-02, 03, 04: shows loading status while LoadSession is pending, commits base prefix at +0ms on chunk failure, renders localized retry bar, and retries cleanly into full text', async () => {
    const enc = new TextEncoder()
    const sid = 'sess-two-phase'
    const prefix = '第一部分讲义前缀 '.repeat(400)
    const tail = '第二十节完整正文结尾 '.repeat(400)
    const fullText = prefix + tail
    const fullBytes = enc.encode(fullText)
    const fullSha = sha256Hex(fullBytes)

    let resolveLoadSession!: (snap: CanonicalSessionSnapshot) => void
    let failChunkFetch = true

    const { client } = makeMockClient({
      query: async (req) => {
        if (req.op === 'load_session' && req.session_id === sid) {
          const snap = await new Promise<CanonicalSessionSnapshot>((resolve) => {
            resolveLoadSession = resolve
          })
          return { op: 'session_loaded', snapshot: snap }
        }
        if (req.op === 'read_timeline_entry_text_chunk') {
          if (failChunkFetch) throw new Error('chunk timeout')
          const prefixLen = enc.encode(prefix).length
          const tailBytes = enc.encode(tail)
          const relOff = req.offset - prefixLen
          const endRel = Math.min(tailBytes.length, relOff + req.max_bytes)
          // Avoid splitting multi-byte UTF-8 characters
          let safeEnd = endRel
          while (safeEnd > relOff && safeEnd < tailBytes.length && (tailBytes[safeEnd] & 0xc0) === 0x80) {
            safeEnd -= 1
          }
          const chunkStr = new TextDecoder().decode(tailBytes.slice(relOff, safeEnd))
          const nextOff = req.offset + enc.encode(chunkStr).length
          const done = nextOff >= fullBytes.length
          return {
            op: 'timeline_entry_text_chunk',
            session_id: sid,
            seq: 2,
            offset: req.offset,
            total_bytes: fullBytes.length,
            text_chunk: chunkStr,
            content_sha256: fullSha,
            done,
            next_offset: done ? null : nextOff,
          }
        }
        return { op: 'session_list', sessions: [] } as unknown as QueryResponse
      },
    })

    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      sessions: [makeSummary(sid)],
      snapshots: {},
      activeSessionId: null,
    })

    const el = await mountNode(<ChatView />)

    // Start selectSession (LoadSession stays pending) -> loading status visible, NOT welcome state
    let selectPromise!: Promise<void>
    await act(async () => {
      selectPromise = useAppStore.getState().selectSession(sid)
      await Promise.resolve()
    })
    expect(useAppStore.getState().loadingSessionId).toBe(sid)
    expect(el.querySelector('[data-slot="chat-session-loading"]')?.getAttribute('role')).toBe('status')
    expect(el.querySelector('[data-slot="chat-welcome-state"]')).toBeNull()

    // Resolve LoadSession while chunk fetch fails -> base prefix committed immediately + retry bar shown
    await act(async () => {
      resolveLoadSession(
        makeSnapshot(sid, [
          {
            seq: 1,
            session_id: sid,
            timestamp_ms: 1,
            kind: { kind: 'user_message', text: '请写 20 节讲义', attachments: [], mentions: [] },
          },
          {
            seq: 2,
            session_id: sid,
            timestamp_ms: 2,
            kind: {
              kind: 'assistant_message',
              turn_id: 'turn-long',
              attempt_epoch: 1,
              bot_id: 'bot-architect',
              backend_id: 'codex',
              model_id: 'gpt-5',
              text: prefix,
              tool_receipts: [],
              full_text_bytes: fullBytes.length,
              full_text_sha256: fullSha,
            },
          },
        ]),
      )
      await selectPromise
    })

    expect(useAppStore.getState().loadingSessionId).toBeNull()
    expect(el.querySelector('[data-slot="chat-session-loading"]')).toBeNull()
    expect(el.textContent).toContain('请写 20 节讲义')
    expect(el.textContent).toContain('第一部分讲义前缀')
    const statusBar = el.querySelector<HTMLElement>('[data-slot="assistant-full-text-status"]')
    expect(statusBar).not.toBeNull()
    const retryBtn = statusBar!.querySelector<HTMLButtonElement>('[data-retry-full-text]')
    expect(retryBtn).not.toBeNull()

    // Now allow chunk fetch and click retry -> replaces with full text and clears status bar
    failChunkFetch = false
    await act(async () => {
      retryBtn!.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(el.querySelector('[data-slot="assistant-full-text-status"]')).toBeNull()
    expect(el.textContent).toContain('第二十节完整正文结尾')
  })

  it('INV-V412-SEC4-05, 06, 07: <8 rows with 60KB+ text stays normal-flow under Safari WKWebView UA (0 blank pane across round-trip), and >=8 rows triggers blank-list self-healing circuit breaker', async () => {
    const uaSpy = vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue(SAFARI_WKWEBVIEW_UA)
    try {
      expect(CHAT_VIRTUALIZE_THRESHOLD).toBe(24)
      expect(CHAT_VIRTUALIZE_CHAR_THRESHOLD).toBe(16_000)
      expect(CHAT_VIRTUALIZE_MIN_ROWS_FOR_CHAR_BUDGET).toBe(8)

      const giant60Kb = '第1节光学推导\n' + '核心段落内容。\n'.repeat(2800) + '第20节最终结语'
      const twoRowEntries: TimelineEntry[] = [
        {
          seq: 1,
          session_id: 'sess-lecture-2row',
          timestamp_ms: 1,
          kind: { kind: 'user_message', text: '写 20 节 40 表', attachments: [], mentions: [] },
        },
        {
          seq: 2,
          session_id: 'sess-lecture-2row',
          timestamp_ms: 2,
          kind: {
            kind: 'assistant_message',
            turn_id: 't-giant',
            attempt_epoch: 1,
            bot_id: 'bot-architect',
            backend_id: 'codex',
            model_id: 'gpt-5',
            text: giant60Kb,
            tool_receipts: [],
          },
        },
      ]

      // Round-trip: lecture -> pause-lab -> lecture under Safari WKWebView UA
      const el = await mountNode(
        <div data-slot="chat-scroll-region" style={{ height: '640px', overflowY: 'auto' }}>
          <ChatMessageList
            entries={twoRowEntries}
            sessionId="sess-lecture-2row"
            isGroupChat={false}
            bots={[]}
            resolveBotAvatar={() => undefined}
            backendDisplayName={(id) => id}
            forcedExpandedCalls={{}}
            highlightedCallId={null}
            resolvingToolApprovalId={null}
            onReply={() => {}}
          />
        </div>,
      )
      expect(el.querySelector('[data-slot="chat-message-list"]')?.getAttribute('data-virtualized')).toBe('false')
      expect(el.querySelectorAll('[data-entry-seq]')).toHaveLength(2)
      expect(el.textContent).toContain('第20节最终结语')

      // >=8 rows with >16KB text starts virtualized, then if Virtuoso renders 0 [data-index] items
      // under layout-less WKWebView with inherited scrollTop = 1000, circuit breaker resets scrollTop=0
      // and falls back to normal-flow so all 8 rows render.
      vi.useFakeTimers()
      const eightRowEntries: TimelineEntry[] = Array.from({ length: 8 }, (_, idx) => {
        const seq = idx + 1
        return seq % 2 === 1
          ? {
              seq,
              session_id: 'sess-8row-breaker',
              timestamp_ms: seq,
              kind: { kind: 'user_message' as const, text: `Prompt ${seq}`, attachments: [], mentions: [] },
            }
          : {
              seq,
              session_id: 'sess-8row-breaker',
              timestamp_ms: seq,
              kind: {
                kind: 'assistant_message' as const,
                turn_id: `t-${seq}`,
                attempt_epoch: 1,
                bot_id: 'bot-architect',
                backend_id: 'codex',
                model_id: 'gpt-5',
                text: seq === 8 ? giant60Kb : `Reply ${seq}`,
                tool_receipts: [],
              },
            }
      })

      const host8 = await mountNode(
        <div data-slot="chat-scroll-region" style={{ height: '640px', overflowY: 'auto' }}>
          <ChatMessageList
            entries={eightRowEntries}
            sessionId="sess-8row-breaker"
            isGroupChat={false}
            bots={[]}
            resolveBotAvatar={() => undefined}
            backendDisplayName={(id) => id}
            forcedExpandedCalls={{}}
            highlightedCallId={null}
            resolvingToolApprovalId={null}
            onReply={() => {}}
          />
        </div>,
      )
      const scroller8 = host8.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      scroller8.scrollTop = 1000
      expect(host8.querySelector('[data-slot="chat-message-list"]')?.getAttribute('data-virtualized')).toBe('true')

      // Advance past stage 1 (250ms + 2 rAFs) and stage 2 (250ms + 1 rAF) -> scrollTop reset to 0 & falls back to normal flow
      await act(async () => {
        vi.advanceTimersByTime(700)
      })
      expect(scroller8.scrollTop).toBe(0)
      expect(host8.querySelector('[data-slot="chat-message-list"]')?.getAttribute('data-virtualized')).toBe('false')
      expect(host8.querySelectorAll('[data-entry-seq]')).toHaveLength(8)
    } finally {
      uaSpy.mockRestore()
    }
  })

  it('INV-V412-SEC4-11: TauriTransport pre-validates read_timeline_entry_text_chunk bounds before invoking native bridge', async () => {
    const invokeSpy = vi.fn().mockResolvedValue({})
    const transport = new TauriTransport({
      invoke: invokeSpy,
      listen: async () => () => {},
    })

    const badQueries: QueryRequest[] = [
      { op: 'read_timeline_entry_text_chunk', session_id: 's1', seq: 0, offset: 0, max_bytes: 1024 },
      { op: 'read_timeline_entry_text_chunk', session_id: 's1', seq: 1, offset: 262_145, max_bytes: 1024 },
      { op: 'read_timeline_entry_text_chunk', session_id: 's1', seq: 1, offset: 0, max_bytes: 3 },
      { op: 'read_timeline_entry_text_chunk', session_id: 's1', seq: 1, offset: 0, max_bytes: 24_577 },
    ]
    for (const q of badQueries) {
      await expect(transport.query(q)).rejects.toThrow()
    }
    expect(invokeSpy).not.toHaveBeenCalled()
  })
})

// ═══════════════════════════════════════════════════════════════════════════
// 4. V412 §5 Track 2 (INV-V412-SEC5-08..14): Permission-Level & Binding Guidance
// ═══════════════════════════════════════════════════════════════════════════
describe('V412 §5 Track 2 (INV-V412-SEC5-08..14): Permission-Level & Workspace-Binding Aware Guidance', () => {
  const UPGRADE_PHRASES: Record<LocaleCode, readonly string[]> = {
    en: ['Controlled Approval', 'Workspace Auto'],
    es: ['Aprobación controlada', 'Automático en el espacio'],
    fr: ['Approbation contrôlée', 'Automatique dans l’espace'],
    ja: ['承認制御', 'ワークスペース自動'],
    pt: ['Aprovação controlada', 'Automático no workspace'],
    'zh-CN': ['受控审批', '工作区自动'],
    'zh-TW': ['受控審批', '工作區自動'],
  }

  it('INV-V412-SEC5-08..12: routes policy boundary details + bare PolicyDenied across 7 locales by (workspaceBound, effectivePermissionMode) without suggesting upgrade in auto/controlled modes, and preserves V416 §1 non-collapsed Invalid scope guidance', async () => {
    const probes = [
      'PolicyDenied: Workspace permission boundary',
      'PolicyDenied: Only workspace reads can be granted',
    ]

    for (const locale of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await act(async () => {
        await i18n.changeLanguage(locale)
      })
      const L = ALL_LOCALES[locale].errors

      for (const probe of probes) {
        // Rule 0: omitted context preserves legacy fallback
        const legacy = matchSystemRejectionMessage(probe)
        expect(legacy?.reason).toBeTruthy()

        // Rule 1: unbound workspace takes highest precedence
        const unbound = matchSystemRejectionMessage(probe, {
          effectivePermissionMode: 'workspace_auto',
          workspaceBound: false,
        })
        expect(unbound?.reason).toBe(L.policyDeniedUnboundWorkspace)

        // Rule 2: read_only_plan guides switching to Controlled / Auto
        const ro = matchSystemRejectionMessage(probe, {
          effectivePermissionMode: 'read_only_plan',
          workspaceBound: true,
        })
        expect(ro?.reason).toBe(L.policyDeniedWorkspaceBoundaryReadOnly)

        // Rule 3: controlled_approval NEVER suggests switching to Controlled Approval / Workspace Auto
        const controlled = matchSystemRejectionMessage(probe, {
          effectivePermissionMode: 'controlled_approval',
          workspaceBound: true,
        })
        expect(controlled?.reason).toBe(L.policyDeniedWorkspaceBoundaryControlled)
        for (const phrase of UPGRADE_PHRASES[locale]) {
          expect(controlled?.reason, `${locale} controlled leaked "${phrase}"`).not.toContain(phrase)
        }

        // Rule 4: workspace_auto & full_autonomy NEVER suggest switching to Controlled Approval / Workspace Auto
        for (const autoMode of ['workspace_auto', 'full_autonomy'] as const satisfies readonly SessionPermissionMode[]) {
          const autoRes = matchSystemRejectionMessage(probe, {
            effectivePermissionMode: autoMode,
            workspaceBound: true,
          })
          expect(autoRes?.reason).toBe(L.policyDeniedWorkspaceBoundaryAuto)
          for (const phrase of UPGRADE_PHRASES[locale]) {
            expect(autoRes?.reason, `${locale} ${autoMode} leaked "${phrase}"`).not.toContain(phrase)
          }
        }
      }

      // V416 §1 (INV-V416-SEC1-05): Invalid scope, escalation or read-only mode maps directly without collapsing into workspace boundary auto
      const invalidScopeAuto = matchSystemRejectionMessage(
        'PolicyDenied: Invalid scope, escalation or read-only mode',
        { effectivePermissionMode: 'workspace_auto', workspaceBound: true },
      )
      expect(invalidScopeAuto?.reason).toBe(L.policyDeniedInvalidScopeEscalationOrReadOnly)
      expect(invalidScopeAuto?.reason).not.toBe(L.policyDeniedWorkspaceBoundaryAuto)

      // Unbound bare PolicyDenied also triggers policyDeniedUnboundWorkspace
      expect(
        matchSystemRejectionMessage('PolicyDenied', {
          effectivePermissionMode: 'workspace_auto',
          workspaceBound: false,
        })?.reason,
      ).toBe(L.policyDeniedUnboundWorkspace)
      expect(
        localizeAssistantRejectionText('PolicyDenied: Workspace permission boundary', {
          effectivePermissionMode: 'workspace_auto',
          workspaceBound: true,
        }),
      ).toContain(L.policyDeniedWorkspaceBoundaryAuto)
    }
  })

  it('INV-V412-SEC5-10 & 14: resolveEffectivePermissionMode clamps by global ceiling, ancestor chain, and readOnlyBot, and RichToolReceiptCard reflects passed primitive props', async () => {
    const parent = makeSummary('sess-parent', { permission_mode: 'read_only_plan' })
    const child = makeSummary('sess-child', {
      permission_mode: 'workspace_auto',
      parent_session_id: 'sess-parent',
    })

    // Ancestor clamp -> read_only_plan
    expect(
      resolveEffectivePermissionMode({
        requestedMode: 'workspace_auto',
        globalCeiling: 'l3',
        sessionId: 'sess-child',
        sessions: [parent, child],
      }).effectiveMode,
    ).toBe('read_only_plan')

    // Global ceiling clamp -> read_only_plan
    expect(
      resolveEffectivePermissionMode({
        requestedMode: 'workspace_auto',
        globalCeiling: 'l0',
        sessionId: 'sess-parent',
      }).effectiveMode,
    ).toBe('read_only_plan')

    // Read-only bot clamp -> read_only_plan
    expect(
      resolveEffectivePermissionMode({
        requestedMode: 'full_autonomy',
        globalCeiling: 'l3',
        readOnlyBot: true,
      }).effectiveMode,
    ).toBe('read_only_plan')

    // RichToolReceiptCard renders WorkspaceAuto-aware hint when effectivePermissionMode='workspace_auto' & workspaceBound=true
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const el = await mountNode(
      <RichToolReceiptCard
        receipt={{
          call_id: 'call-perm-1',
          tool_name: 'native_permission_denied',
          tier: 'write_or_command_card',
          status: 'failed',
          summary: 'PolicyDenied: Workspace permission boundary',
          affected_target: '.hexagon/skills',
          digest: null,
        }}
        turnId="t1"
        sessionId="s1"
        effectivePermissionMode="workspace_auto"
        workspaceBound={true}
        forcedExpanded={true}
      />,
    )
    expect(el.textContent).toContain(zhCnLocale.errors.policyDeniedWorkspaceBoundaryAuto)
    expect(el.textContent).not.toContain('受控审批')
    expect(el.textContent).not.toContain('工作区自动')
  })
})

// ═══════════════════════════════════════════════════════════════════════════
// 5. V412 §6 Track 1 (INV-V412-SEC6-01..08): PtyDrawer Manual Size Persistence & Auto
// ═══════════════════════════════════════════════════════════════════════════
describe('V412 §6 Track 1 (INV-V412-SEC6-01..08): PtyDrawer Manual Size Persistence, Rollback & Auto Button', () => {
  it('persists manual 80x24 across collapse/reopen unmount & ResizeObserver, rolls back on failure, isolates tabs, and restores auto via [data-pty-resize-auto]', async () => {
    const origGetContext = HTMLCanvasElement.prototype.getContext
    const origRO = globalThis.ResizeObserver
    const uaSpy = vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue(SAFARI_WKWEBVIEW_UA)
    const roCallbacks: Array<() => void> = []

    HTMLCanvasElement.prototype.getContext = vi.fn(() => ({})) as unknown as typeof origGetContext
    globalThis.ResizeObserver = class MockRO {
      constructor(cb: () => void) {
        roCallbacks.push(cb)
      }
      observe() {}
      disconnect() {}
      unobserve() {}
    } as unknown as typeof ResizeObserver

    let failNextResize = false
    const resizeCalls: Array<{ id: string; cols: number; rows: number }> = []
    const { client } = makeMockClient({
      query: async () => ({ op: 'session_list', sessions: [] }) as unknown as QueryResponse,
      command: async (req) => {
        if (req.op === 'resize_pty_session') {
          resizeCalls.push({
            id: req.pty_session_id,
            cols: req.dimensions.cols,
            rows: req.dimensions.rows,
          })
          if (failNextResize) {
            failNextResize = false
            throw new Error('resize failed')
          }
          return {
            op: 'pty_session_resized',
            pty_session_id: req.pty_session_id,
            dimensions: req.dimensions,
          }
        }
        return { op: 'pong', server_time_ms: Date.now() } as unknown as CommandResponse
      },
    })

    try {
      await useAppStore.getState().setClient(client)
      const ptyA: PtySessionSummary = {
        pty_session_id: 'pty-a',
        title: 'Shell A',
        state: 'running',
        dimensions: { cols: 92, rows: 7 },
        started_at_ms: Date.now(),
      }
      const ptyB: PtySessionSummary = {
        pty_session_id: 'pty-b',
        title: 'Shell B',
        state: 'running',
        dimensions: { cols: 100, rows: 24 },
        started_at_ms: Date.now(),
      }
      useAppStore.setState({
        ptyDrawerOpen: true,
        ptyTabs: [
          {
            id: 'pty-a',
            title: 'Shell A',
            session: ptyA,
            chunks: [],
            totalChunksReceived: 0,
            oscEvents: [],
            backpressure: null,
            exited: null,
          },
          {
            id: 'pty-b',
            title: 'Shell B',
            session: ptyB,
            chunks: [],
            totalChunksReceived: 0,
            oscEvents: [],
            backpressure: null,
            exited: null,
          },
        ],
        activePtyTabId: 'pty-a',
        ptySession: ptyA,
        ptyChunks: [],
        ptyTotalChunksReceived: 0,
        ptyOscEvents: [],
        ptyBackpressure: null,
        ptyExited: null,
      })

      const el = await mountNode(<PtyDrawer />)
      await act(async () => {
        await Promise.resolve()
        await new Promise((r) => setTimeout(r, 30))
      })

      // Auto button is active initially
      expect(el.querySelector('[data-pty-resize-auto]')?.getAttribute('aria-pressed')).toBe('true')
      expect(getPtySizePolicy('pty-a').mode).toBe('auto')

      // 1. Failed manual resize rolls back BOTH policy & xterm (INV-V412-SEC6-01)
      failNextResize = true
      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-pty-resize-compact]')!.click()
        await Promise.resolve()
        await Promise.resolve()
      })
      expect(getPtySizePolicy('pty-a').mode).toBe('auto')
      expect(xtermMocks.instances[xtermMocks.instances.length - 1]?.cols).toBe(92)
      expect(xtermMocks.instances[xtermMocks.instances.length - 1]?.rows).toBe(7)

      // 2. Successful 80x24 manual preset sets policy, calls xterm.resize(80,24), updates daemon & overflow-auto
      resizeCalls.length = 0
      xtermMocks.resizeSpy.mockClear()
      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-pty-resize-compact]')!.click()
        await Promise.resolve()
        await Promise.resolve()
      })
      expect(getPtySizePolicy('pty-a')).toEqual({ mode: 'manual', dimensions: { cols: 80, rows: 24 } })
      expect(xtermMocks.resizeSpy).toHaveBeenCalledWith(80, 24)
      expect(resizeCalls).toEqual([{ id: 'pty-a', cols: 80, rows: 24 }])
      expect(el.querySelector('[data-pty-dimensions]')?.textContent).toBe('80×24')
      expect(el.querySelector('[data-slot="pty-xterm-host"]')?.className).toContain('overflow-auto')

      // 3. ResizeObserver in manual mode NEVER calls fitAddon.fit() or sends ResizePtySession (INV-V412-SEC6-03)
      xtermMocks.fitSpy.mockClear()
      resizeCalls.length = 0
      await act(async () => {
        for (const cb of roCallbacks) cb()
      })
      expect(xtermMocks.fitSpy).not.toHaveBeenCalled()
      expect(resizeCalls).toHaveLength(0)

      // 4. Collapse drawer unmount -> reopen drawer: mounts directly at 80x24, 0 fitAddon.fit(), 0 ResizePtySession (INV-V412-SEC6-02)
      await act(async () => {
        useAppStore.setState({ ptyDrawerOpen: false })
      })
      expect(el.querySelector('[data-slot="pty-drawer"]')).toBeNull()

      xtermMocks.fitSpy.mockClear()
      xtermMocks.resizeSpy.mockClear()
      resizeCalls.length = 0
      await act(async () => {
        useAppStore.setState({ ptyDrawerOpen: true })
        await Promise.resolve()
        await new Promise((r) => setTimeout(r, 40))
      })
      expect(xtermMocks.fitSpy).not.toHaveBeenCalled()
      expect(xtermMocks.resizeSpy).toHaveBeenCalledWith(80, 24)
      expect(resizeCalls).toHaveLength(0)
      expect(el.querySelector('[data-pty-dimensions]')?.textContent).toBe('80×24')

      // 5. Tab isolation (INV-V412-SEC6-04): pty-b remains auto while pty-a stays manual 80x24
      expect(getPtySizePolicy('pty-b').mode).toBe('auto')
      expect(getPtySizePolicy('pty-a')).toEqual({ mode: 'manual', dimensions: { cols: 80, rows: 24 } })

      // 6. Click [data-pty-resize-auto] restores auto, calls fitAddon.fit(), syncs daemon (INV-V412-SEC6-05)
      xtermMocks.fitSpy.mockClear()
      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-pty-resize-auto]')!.click()
        await Promise.resolve()
        await Promise.resolve()
      })
      expect(getPtySizePolicy('pty-a').mode).toBe('auto')
      expect(xtermMocks.fitSpy).toHaveBeenCalled()
      expect(resizeCalls).toContainEqual({ id: 'pty-a', cols: 92, rows: 7 })

      // 7. Prune removes closed sessions (INV-V412-SEC6-06)
      setPtyManualDimensions('pty-stale', { cols: 120, rows: 36 })
      prunePtySizePolicies(['pty-a', 'pty-b'])
      expect(getPtySizePolicy('pty-stale').mode).toBe('auto')
    } finally {
      HTMLCanvasElement.prototype.getContext = origGetContext
      globalThis.ResizeObserver = origRO
      uaSpy.mockRestore()
    }
  })

  it('INV-V412-SEC4-12, SEC5-13, SEC6-08: enforces 7-locale 3,205-key symmetry, 0 FORBIDDEN_RE, 0 Latin CJK leaks for all V413 keys', () => {
    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3236)

    const v413Keys = [
      'chat.loadingSession',
      'chat.fullTextHydrationFailed',
      'chat.fullTextHydrationRetry',
      'errors.policyDeniedUnboundWorkspace',
      'errors.policyDeniedWorkspaceBoundaryReadOnly',
      'errors.policyDeniedWorkspaceBoundaryControlled',
      'errors.policyDeniedWorkspaceBoundaryAuto',
      'pty.resizeAuto',
    ] as const

    for (const [locale, data] of Object.entries(ALL_LOCALES) as Array<[LocaleCode, typeof enLocale]>) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3236)
      expect(keys, `${locale} key set`).toEqual(enKeys)
      for (const k of v413Keys) {
        const val = flat[k]
        expect(val, `${locale}.${k} non-empty`).toBeTruthy()
        expect(FORBIDDEN_RE.test(val), `${locale}.${k} FORBIDDEN_RE`).toBe(false)
        if (LATIN_LOCALES.includes(locale)) {
          expect(CJK_RE.test(val), `${locale}.${k} Latin CJK leak`).toBe(false)
        }
      }
    }
  })
})
