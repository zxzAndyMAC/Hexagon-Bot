// D82-UI-CURE Regression Suite (Demo v3.7.18 · INV-D82-01/04/05/06, 7-Locale Parity, CJK & D59 Guards).
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  CanonicalSessionSnapshot,
  CommandRequest,
  ProposedPlanCard,
  QueryRequest,
  QueryResponse,
  SessionSummary,
  TimelineEntry,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ChatView } from '@/components/views/ChatView'
import { RouteTargetCascader, type RouteTargetSelection } from '@/components/ui/RouteTargetCascader'
import { groupCascaderAgents } from '@/components/ui/routeCascaderHelpers'
import { formatProtocolErrorMessage, formatServiceConflictMessage } from '@/lib/formatProtocolError'
import { loadFullSessionSnapshot } from '@/stores/sessionSnapshotLoader'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException, type HexClient } from '@/transport/client'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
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
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

async function flushMicrotasks(): Promise<void> {
  await act(async () => {
    for (let i = 0; i < 6; i += 1) {
      await Promise.resolve()
    }
  })
}

function wrapClient(
  base: DemoTransport,
  overrides: {
    query?: HexClient['query']
    command?: HexClient['command']
  },
): HexClient {
  return new Proxy(base, {
    get(target, prop, receiver) {
      if (prop === 'query' && overrides.query) return overrides.query
      if (prop === 'command' && overrides.command) return overrides.command
      const value = Reflect.get(target, prop, receiver)
      return typeof value === 'function' ? value.bind(target) : value
    },
  }) as unknown as HexClient
}

function makeSummary(sessionId: string, lastSeq: number): SessionSummary {
  return {
    session_id: sessionId,
    host_id: { kind: 'local_host' },
    title: 'FlowForge-三引擎实战群-V16',
    target: { kind: 'direct_bot', bot_id: 'bot-architect' },
    workspace: { kind: 'unbound' },
    last_seq: lastSeq,
    is_running: false,
    active_cua_state: null,
    created_at_ms: 1_700_000_000_000,
    updated_at_ms: 1_700_000_200_000,
  }
}

function makePlanA(sessionId: string): ProposedPlanCard {
  return {
    plan_id: 'plan-d82-a',
    session_id: sessionId,
    turn_id: 'turn-18',
    title: 'D82 Multi-Page Hydration Plan',
    steps: [
      { step_id: 'step-1', summary: 'Hydrate page 1', completed: true },
      { step_id: 'step-2', summary: 'Hydrate page 2', completed: false },
    ],
    status: 'pending',
    created_at_ms: 1_700_000_050_000,
    updated_at_ms: 1_700_000_060_000,
  }
}

function makeNineReceipts(): ToolReceiptSummary[] {
  const reads: ToolReceiptSummary[] = Array.from({ length: 8 }, (_, idx) => ({
    call_id: `call-read-${idx + 1}`,
    tool_name: 'read_file',
    tier: 'read_chip',
    status: 'committed',
    summary: `Read file src/mod_${idx + 1}.rs`,
    affected_target: `src/mod_${idx + 1}.rs`,
  }))
  const approvalCard: ToolReceiptSummary = {
    call_id: 'call-write-approval-9',
    tool_name: 'apply_patch',
    tier: 'write_or_command_card',
    status: 'committed',
    summary: 'Patched transport/wire/sessions.rs',
    affected_target: 'crates/hex-daemon/src/transport/wire/sessions.rs',
    payload: {
      kind: 'approval',
      approval_id: 'appr-d82-9',
      tool_name: 'apply_patch',
      tier: 'l1',
      target: 'crates/hex-daemon/src/transport/wire/sessions.rs',
      requires_host_approval_receipt: false,
      resolution: 'approved_once',
    },
  }
  return [...reads, approvalCard]
}

function buildTwentyEntryPages(sessionId: string): {
  page1: CanonicalSessionSnapshot
  page2: CanonicalSessionSnapshot
  planA: ProposedPlanCard
  summary: SessionSummary
} {
  const summary = makeSummary(sessionId, 20)
  const planA = makePlanA(sessionId)
  const page1Entries: TimelineEntry[] = []
  for (let seq = 1; seq <= 17; seq += 1) {
    const isUser = seq % 2 === 1 // seq 17 is user_message!
    page1Entries.push({
      seq,
      session_id: sessionId,
      timestamp_ms: 1_700_000_000_000 + seq * 1000,
      kind: isUser
        ? { kind: 'user_message', text: `User turn prompt #${seq}`, attachments: [], mentions: [] }
        : {
            kind: 'assistant_message',
            bot_id: 'bot-architect',
            turn_id: `turn-${seq}`,
            attempt_epoch: 1,
            backend_id: 'deepseek',
            model_id: 'deepseek-r1',
            text: `Assistant reply #${seq}`,
            tool_receipts: [],
          },
    })
  }

  const page2Entries: TimelineEntry[] = [
    {
      seq: 18,
      session_id: sessionId,
      timestamp_ms: 1_700_000_018_000,
      kind: {
        kind: 'assistant_message',
        bot_id: 'bot-architect',
        turn_id: 'turn-18',
        attempt_epoch: 1,
        backend_id: 'deepseek',
        model_id: 'deepseek-r1',
        text: 'DeepSeek completed seq 18 analysis with 9 tool receipts.',
        tool_receipts: makeNineReceipts(),
      },
    },
    {
      seq: 19,
      session_id: sessionId,
      timestamp_ms: 1_700_000_019_000,
      kind: {
        kind: 'user_message',
        text: 'Follow up question at seq 19',
        attachments: [],
        mentions: [],
      },
    },
    {
      seq: 20,
      session_id: sessionId,
      timestamp_ms: 1_700_000_020_000,
      kind: {
        kind: 'assistant_message',
        bot_id: 'bot-architect',
        turn_id: 'turn-20',
        attempt_epoch: 1,
        backend_id: 'bailian-1',
        model_id: 'qwen-max',
        text: 'Bailian completed seq 20 summary.',
        tool_receipts: [
          {
            call_id: 'call-seq20-read',
            tool_name: 'read_file',
            tier: 'read_chip',
            status: 'committed',
            summary: 'Read README.md',
          },
        ],
      },
    },
  ]

  const page1: CanonicalSessionSnapshot = {
    summary,
    from_seq: 0,
    head_seq: 20,
    truncated: true,
    entries: page1Entries,
    active_turns: [],
    active_cua: null,
    proposed_plans: [planA],
  }

  const page2: CanonicalSessionSnapshot = {
    summary,
    from_seq: 17,
    head_seq: 20,
    truncated: false,
    entries: page2Entries,
    active_turns: [],
    active_cua: null,
    proposed_plans: [],
  }

  return { page1, page2, planA, summary }
}

function makeBackend(overrides: Partial<AgentBackendStatus>): AgentBackendStatus {
  return {
    backend_id: 'backend-1',
    host_id: { kind: 'local_host' },
    display_name: 'Backend',
    kind: 'cli',
    brand_key: 'codex',
    available_models: ['default'],
    model_descriptors: [{ id: 'default', display_name: 'Default' }],
    capabilities: {
      streaming: true,
      native_tools: true,
      mcp_injection: false,
      session_resume: true,
      multimodal_vision: false,
      exact_usage_tokens: true,
      quota_probe: false,
      cua_compatible: false,
      cancel_inflight: true,
    },
    orthogonal: {
      installation: { kind: 'available', version: '1.0.0' },
      auth: 'authenticated',
      protocol: { kind: 'cli' },
      driver_version: '1.0.0',
      privilege_boundary: 'local_user_privilege',
      inspected_at_ms: 1_700_000_000_000,
    },
    dispatch_readiness: 'ready_direct',
    ui_status: { primary: 'ready', sub_badges: [], cooling_down_until_ms: null },
    ...overrides,
  }
}

function flattenLocale(obj: Record<string, unknown>, prefix = '', out = new Map<string, string>()): Map<string, string> {
  for (const [key, val] of Object.entries(obj)) {
    const full = prefix ? `${prefix}.${key}` : key
    if (val && typeof val === 'object' && !Array.isArray(val)) {
      flattenLocale(val as Record<string, unknown>, full, out)
    } else if (typeof val === 'string') {
      out.set(full, val)
    }
  }
  return out
}

function placeholdersOf(text: string): string[] {
  return [...text.matchAll(/\{\{\s*([\w.-]+)\s*\}\}/g)].map((m) => m[1]).sort()
}

describe('D82-UI-CURE Regression Suite (Demo v3.7.18)', () => {
  beforeEach(async () => {
    vi.useRealTimers()
    localStorage.clear()
    await i18n.changeLanguage('en')
    demo = new DemoTransport()
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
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
    await act(async () => {
      await useAppStore.getState().disposeTransport()
    })
    await i18n.changeLanguage('en')
    vi.restoreAllMocks()
  })

  // =========================================================================
  // P0-1 / INV-D82-01: Multi-page Session Hydration & Truncated Banner Guard
  // =========================================================================
  describe('P0-1 / INV-D82-01: Multi-page session hydration & truncated retry-banner suppression', () => {
    it('hydrates 2-page seq 1..20 via selectSession & refreshSessionSnapshot, preserves Page 1 proposed_plans, renders seq 18 bubble + 9 tool receipts, and renders 0 retry-last-turn-bar', async () => {
      const sid = 'sess-d82-paginated'
      const { page1, page2, planA, summary } = buildTwentyEntryPages(sid)
      const loadCalls: Array<{ since_seq?: number | null; limit?: number | null }> = []

      const wrapped = wrapClient(demo, {
        query: async (req: QueryRequest): Promise<QueryResponse> => {
          if (req.op === 'load_session' && req.session_id === sid) {
            loadCalls.push({ since_seq: req.since_seq, limit: req.limit })
            if (req.since_seq == null || req.since_seq === 0) {
              return { op: 'session_loaded', snapshot: page1 }
            }
            if (req.since_seq === 17) {
              return { op: 'session_loaded', snapshot: page2 }
            }
          }
          return demo.query(req)
        },
      })

      await act(async () => {
        await useAppStore.getState().setClient(wrapped)
        useAppStore.setState((s) => ({ sessions: [summary, ...s.sessions] }))
        await useAppStore.getState().selectSession(sid)
      })
      await flushMicrotasks()

      expect(loadCalls).toEqual([
        { since_seq: null, limit: null },
        { since_seq: 17, limit: null },
      ])

      const hydrated = useAppStore.getState().snapshots[sid]
      expect(hydrated).toBeDefined()
      expect(hydrated.entries).toHaveLength(20)
      expect(hydrated.entries[0].seq).toBe(1)
      expect(hydrated.entries[19].seq).toBe(20)
      expect(hydrated.from_seq).toBe(0)
      expect(hydrated.truncated).toBe(false)
      expect(hydrated.proposed_plans).toEqual([planA])

      const seq18 = hydrated.entries.find((e) => e.seq === 18)
      expect(seq18?.kind.kind).toBe('assistant_message')
      if (seq18?.kind.kind === 'assistant_message') {
        expect(seq18.kind.tool_receipts).toHaveLength(9)
      }

      // Mount ChatView and assert seq 18 bubble + receipts are present and retry-last-turn-bar is absent
      const el = await mountNode(<ChatView />)
      expect(el.textContent).toContain('DeepSeek completed seq 18 analysis with 9 tool receipts.')
      expect(el.textContent).toContain('Patched transport/wire/sessions.rs')
      expect(el.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()

      // Verify refreshSessionSnapshot also hydrates all 20 entries and preserves proposed_plans
      loadCalls.length = 0
      let refreshed: CanonicalSessionSnapshot | null = null
      await act(async () => {
        refreshed = await useAppStore.getState().refreshSessionSnapshot(sid)
      })
      expect(loadCalls).toEqual([
        { since_seq: null, limit: null },
        { since_seq: 17, limit: null },
      ])
      expect(refreshed).not.toBeNull()
      expect(refreshed!.entries).toHaveLength(20)
      expect(refreshed!.truncated).toBe(false)
      expect(refreshed!.proposed_plans).toEqual([planA])
    })

    it('turn_completed triggers 1x follow-up refresh when first snapshot is truncated without committed entry, preserving bubble + 9 cards with 0 retry-last-turn-bar', async () => {
      const sid = 'sess-d82-turn-complete'
      const { page1, page2, summary } = buildTwentyEntryPages(sid)
      const page1AtSeq18: CanonicalSessionSnapshot = {
        ...page1,
        head_seq: 18,
        summary: makeSummary(sid, 18),
      }
      const page2AtSeq18: CanonicalSessionSnapshot = {
        ...page2,
        head_seq: 18,
        summary: makeSummary(sid, 18),
        entries: [page2.entries[0]],
        truncated: false,
      }

      let page2Attempts = 0
      const wrapped = wrapClient(demo, {
        query: async (req: QueryRequest): Promise<QueryResponse> => {
          if (req.op === 'load_session' && req.session_id === sid) {
            if (req.since_seq == null || req.since_seq === 0) {
              return { op: 'session_loaded', snapshot: page1AtSeq18 }
            }
            page2Attempts += 1
            if (page2Attempts === 1) {
              throw new Error('transient_page2_error')
            }
            return { op: 'session_loaded', snapshot: page2AtSeq18 }
          }
          return demo.query(req)
        },
      })

      await act(async () => {
        await useAppStore.getState().setClient(wrapped)
        useAppStore.setState((s) => ({
          activeSessionId: sid,
          sessions: [summary, ...s.sessions],
          snapshots: { ...s.snapshots, [sid]: page1AtSeq18 },
        }))
        useAppStore.getState().applyStreamDelta({
          kind: 'turn_started',
          session_id: sid,
          turn_id: 'turn-18',
          bot_id: 'bot-architect',
          attempt_epoch: 1,
          seq: 1,
          timestamp_ms: 1_700_000_018_000,
          backend_id: 'deepseek',
          model_id: 'deepseek-r1',
        })
        useAppStore.getState().applyStreamDelta({
          kind: 'text_delta',
          session_id: sid,
          turn_id: 'turn-18',
          bot_id: 'bot-architect',
          attempt_epoch: 1,
          seq: 2,
          delta: 'DeepSeek completed seq 18 analysis with 9 tool receipts.',
        })
        useAppStore.getState().applyStreamDelta({
          kind: 'turn_completed',
          session_id: sid,
          turn_id: 'turn-18',
          bot_id: 'bot-architect',
          attempt_epoch: 1,
          seq: 3,
          committed_seq: 18,
          active_generation_ms: 1200,
          output_tokens: 420,
          live_tok_per_sec: 35,
        })
      })
      await flushMicrotasks()

      // First refresh failed page 2 (returned truncated seq 1..17 without seq 18);
      // turn_completed detected snap.truncated && !hasCommittedEntry and performed 1x follow-up!
      expect(page2Attempts).toBe(2)
      const finalSnap = useAppStore.getState().snapshots[sid]
      expect(finalSnap.entries).toHaveLength(18)
      expect(finalSnap.truncated).toBe(false)
      const seq18 = finalSnap.entries.find((e) => e.seq === 18)
      expect(seq18?.kind.kind).toBe('assistant_message')
      if (seq18?.kind.kind === 'assistant_message') {
        expect(seq18.kind.tool_receipts).toHaveLength(9)
      }

      const el = await mountNode(<ChatView />)
      expect(el.textContent).toContain('DeepSeek completed seq 18 analysis with 9 tool receipts.')
      expect(el.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()
    })

    it('retains partial entries with truncated:true on Page 2 error and suppresses retry-last-turn-bar & false stale turn_failed', async () => {
      const sid = 'sess-d82-page2-fail'
      const { page1, planA, summary } = buildTwentyEntryPages(sid)

      const wrapped = wrapClient(demo, {
        query: async (req: QueryRequest): Promise<QueryResponse> => {
          if (req.op === 'load_session' && req.session_id === sid) {
            if (req.since_seq == null || req.since_seq === 0) {
              return { op: 'session_loaded', snapshot: page1 }
            }
            throw new Error('network_drop_page_2')
          }
          return demo.query(req)
        },
      })

      await act(async () => {
        await useAppStore.getState().setClient(wrapped)
        useAppStore.setState((s) => ({ sessions: [summary, ...s.sessions] }))
        await useAppStore.getState().selectSession(sid)
      })
      await flushMicrotasks()

      const partialSnap = useAppStore.getState().snapshots[sid]
      expect(partialSnap.entries).toHaveLength(17)
      expect(partialSnap.entries[16].kind.kind).toBe('user_message')
      expect(partialSnap.truncated).toBe(true)
      expect(partialSnap.proposed_plans).toEqual([planA])

      // ChatView MUST NOT render retry-last-turn-bar on a truncated snapshot even though seq 17 is user_message
      const el = await mountNode(<ChatView />)
      expect(el.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()

      // Stale non-matching turn_failed on truncated snapshot MUST be suppressed (hasAssistantAfterLastUser polarity guard)
      await act(async () => {
        useAppStore.getState().applyStreamDelta({
          kind: 'turn_failed',
          session_id: sid,
          turn_id: 'stale-old-turn',
          bot_id: 'bot-architect',
          attempt_epoch: 1,
          seq: 99,
          failure: 'chain_exhausted',
          error: {
            code: 'backend_unavailable',
            message: 'Stale error replay',
            retryable: true,
            recovery_action: { kind: 'retry' },
          },
          per_slot_reasons: [],
        })
      })
      expect(useAppStore.getState().sessionErrors[sid]).toBeUndefined()
    })

    it('stops looping on non-advancing cursor and issues strictly 1 RPC for non-truncated sessions', async () => {
      const sidLoop = 'sess-d82-non-advancing'
      const { page1 } = buildTwentyEntryPages(sidLoop)
      let loopCalls = 0
      const stuckClient = wrapClient(demo, {
        query: async (req: QueryRequest): Promise<QueryResponse> => {
          if (req.op === 'load_session' && req.session_id === sidLoop) {
            loopCalls += 1
            // Buggy server repeats page1 with same max seq 17 and truncated: true
            return { op: 'session_loaded', snapshot: page1 }
          }
          return demo.query(req)
        },
      })

      const stuckResult = await loadFullSessionSnapshot(stuckClient, sidLoop)
      // Call 1 (since_seq: null -> max 17), Call 2 (since_seq: 17 -> max 17 <= prevCursor 17 -> break!)
      expect(loopCalls).toBe(2)
      expect(stuckResult?.truncated).toBe(true)
      expect(stuckResult?.entries).toHaveLength(17)

      // Strictly 1 RPC for non-truncated session
      const sidSingle = 'sess-d82-single'
      let singleCalls = 0
      const singleSnap: CanonicalSessionSnapshot = {
        ...page1,
        summary: makeSummary(sidSingle, 2),
        head_seq: 2,
        truncated: false,
        entries: page1.entries.slice(0, 2),
      }
      const singleClient = wrapClient(demo, {
        query: async (req: QueryRequest): Promise<QueryResponse> => {
          if (req.op === 'load_session' && req.session_id === sidSingle) {
            singleCalls += 1
            return { op: 'session_loaded', snapshot: singleSnap }
          }
          return demo.query(req)
        },
      })
      const singleResult = await loadFullSessionSnapshot(singleClient, sidSingle)
      expect(singleCalls).toBe(1)
      expect(singleResult?.truncated).toBe(false)
      expect(singleResult?.entries).toHaveLength(2)
    })

    it('DemoTransport load_session honors since_seq + limit and computes truncated accurately', async () => {
      const p1 = await demo.query({
        op: 'load_session',
        session_id: 'sess-demo-repo',
        since_seq: null,
        limit: 2,
      })
      expect(p1.op).toBe('session_loaded')
      if (p1.op === 'session_loaded') {
        expect(p1.snapshot.entries.map((e) => e.seq)).toEqual([1, 2])
        expect(p1.snapshot.head_seq).toBe(3)
        expect(p1.snapshot.truncated).toBe(true)
      }

      const p2 = await demo.query({
        op: 'load_session',
        session_id: 'sess-demo-repo',
        since_seq: 2,
        limit: 2,
      })
      expect(p2.op).toBe('session_loaded')
      if (p2.op === 'session_loaded') {
        expect(p2.snapshot.entries.map((e) => e.seq)).toEqual([3])
        expect(p2.snapshot.from_seq).toBe(2)
        expect(p2.snapshot.truncated).toBe(false)
      }
    })
  })

  // =========================================================================
  // P1 / INV-D82-04: T5 Hiring 7-Locale Error Localization
  // =========================================================================
  describe('P1 / INV-D82-04: T5 hiringSlice 7-locale error localization', () => {
    it('localizes "No ready AI engine is available..." to errors.noReadyHiringEngineTitle across all 7 locales with zero English leak', async () => {
      const rawBackendMsg =
        'No ready AI engine is available. Sign in to a local CLI engine in Engine Center or configure a Model Provider to continue.'
      const allLocales = ['zh-CN', 'en', 'zh-TW', 'ja', 'es', 'fr', 'pt'] as const

      for (const lang of allLocales) {
        await act(async () => {
          await i18n.changeLanguage(lang)
          useAppStore.setState({ toasts: [], hiringError: null })
        })

        const wrapped = wrapClient(demo, {
          command: async (cmd: CommandRequest) => {
            if (cmd.op === 'start_hiring_session') {
              throw new ProtocolErrorException({
                code: 'backend_unavailable',
                message: rawBackendMsg,
                retryable: false,
                recovery_action: { kind: 'open_engine_center' },
              })
            }
            return demo.command(cmd)
          },
        })
        await act(async () => {
          await useAppStore.getState().setClient(wrapped)
          await useAppStore.getState().startHiringSession({
            roleIntent: 'Rust Core Engineer',
            workspaceScopeId: null,
          })
        })

        const expected = i18n.t('errors.noReadyHiringEngineTitle')
        const toast = useAppStore.getState().toasts.at(-1)
        const hiringErr = useAppStore.getState().hiringError

        expect(toast?.tone, `${lang} toast tone`).toBe('err')
        expect(toast?.text, `${lang} toast text`).toBe(expected)
        expect(hiringErr, `${lang} hiringError`).toBe(expected)
        if (lang !== 'en') {
          expect(toast?.text, `${lang} no raw English leak`).not.toContain('No ready AI engine')
          expect(hiringErr, `${lang} no raw English leak`).not.toContain('Engine Center')
        }
      }
    })
  })

  // =========================================================================
  // P2(a) / INV-D82-05: H02 Service Conflict 7-Locale Localization
  // =========================================================================
  describe('P2(a) / INV-D82-05: H02 service conflict 7-locale localization & copy hygiene', () => {
    it('maps fallback chain, background utility route, image generation route, and bare Conflict across all 7 locales', async () => {
      const allLocales = ['en', 'zh-CN', 'zh-TW', 'ja', 'es', 'fr', 'pt'] as const
      const cases = [
        {
          raw: 'Conflict: Service is still referenced by an agent fallback chain',
          key: 'providers.deleteConflictFallbackChain',
        },
        {
          raw: 'Service is assigned as the background utility route',
          key: 'providers.deleteConflictBackgroundRoute',
        },
        {
          raw: 'Model is referenced by the image generation route',
          key: 'providers.deleteConflictImageRoute',
        },
        {
          raw: 'Conflict',
          key: 'providers.deleteInUseError',
        },
        {
          raw: 'Resource conflict',
          key: 'providers.deleteInUseError',
        },
      ] as const

      for (const lang of allLocales) {
        await act(async () => {
          await i18n.changeLanguage(lang)
        })

        for (const tc of cases) {
          const expected = i18n.t(tc.key)
          expect(formatServiceConflictMessage(tc.raw), `${lang} formatServiceConflictMessage(${tc.raw})`).toBe(expected)

          // Verify formatProtocolErrorMessage case 'conflict' for the 3 specific reference conflicts
          if (tc.key !== 'providers.deleteInUseError') {
            expect(
              formatProtocolErrorMessage({
                code: 'conflict',
                message: tc.raw,
                retryable: false,
                recovery_action: { kind: 'none' },
              }),
              `${lang} formatProtocolErrorMessage(${tc.raw})`,
            ).toBe(expected)
          }

          // Verify deleteService store action pushes localized toast
          useAppStore.setState({ toasts: [] })
          const wrapped = wrapClient(demo, {
            command: async (cmd: CommandRequest) => {
              if (cmd.op === 'delete_service') {
                throw new ProtocolErrorException({
                  code: 'conflict',
                  message: tc.raw,
                  retryable: false,
                  recovery_action: { kind: 'none' },
                })
              }
              return demo.command(cmd)
            },
          })
          await act(async () => {
            await useAppStore.getState().setClient(wrapped)
          })
          const ok = await useAppStore.getState().deleteService('svc-bailian', 1)
          expect(ok).toBe(false)
          const toast = useAppStore.getState().toasts.at(-1)
          expect(toast?.text, `${lang} deleteService(${tc.raw})`).toBe(expected)
        }
      }
    })

    it('enforces 7-locale parity, 0 CJK leaks in non-CJK locales, and 0 D59 forbidden words for D82 keys', () => {
      const locales: Record<string, Record<string, unknown>> = {
        en: enLocale,
        es: esLocale,
        fr: frLocale,
        ja: jaLocale,
        pt: ptLocale,
        'zh-CN': zhCnLocale,
        'zh-TW': zhTwLocale,
      }
      const d82Keys = [
        'providers.deleteConflictFallbackChain',
        'providers.deleteConflictBackgroundRoute',
        'providers.deleteConflictImageRoute',
      ]
      const enFlat = flattenLocale(enLocale)
      const cjkRe = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
      const d59ForbiddenRe = /relay|中继|中转|中轉|リレー|relais|retransm|proxy|代理/i
      const nonCjkLocales = new Set(['en', 'es', 'fr', 'pt'])

      for (const [lang, json] of Object.entries(locales)) {
        const flat = flattenLocale(json)
        expect(flat.size, `${lang} key count`).toBe(enFlat.size)
        for (const key of d82Keys) {
          const val = flat.get(key)
          expect(val, `${lang}:${key} present`).toBeDefined()
          expect(val!.trim().length, `${lang}:${key} non-empty`).toBeGreaterThan(0)
          expect(placeholdersOf(val!), `${lang}:${key} placeholders`).toEqual([])
          expect(d59ForbiddenRe.test(val!), `${lang}:${key} D59 forbidden word`).toBe(false)
          if (nonCjkLocales.has(lang)) {
            expect(cjkRe.test(val!), `${lang}:${key} CJK leak`).toBe(false)
          }
        }
      }
    })
  })

  // =========================================================================
  // P2(b) / INV-D82-06: RouteTargetCascader Orthogonal Service Grouping
  // =========================================================================
  describe('P2(b) / INV-D82-06: RouteTargetCascader left-column orthogonal service grouping', () => {
    function buildBailianFixture(): AgentBackendStatus[] {
      const cliCodex = makeBackend({
        backend_id: 'codex',
        display_name: 'Codex',
        kind: 'cli',
        brand_key: 'openai',
        available_models: ['gpt-5-codex'],
        model_descriptors: [{ id: 'gpt-5-codex', display_name: 'GPT-5 Codex' }],
      })
      const cliAgy = makeBackend({
        backend_id: 'agy',
        display_name: 'Antigravity',
        kind: 'cli',
        brand_key: 'google',
        available_models: ['gemini-4-neon'],
        model_descriptors: [{ id: 'gemini-4-neon', display_name: 'Gemini 4 Neon' }],
      })
      const bailians: AgentBackendStatus[] = Array.from({ length: 25 }, (_, i) => {
        const n = i + 1
        return makeBackend({
          backend_id: `bailian-uuid-${n}`,
          display_name: 'Bailian Token Plan',
          kind: 'direct_llm',
          brand_key: 'bailian',
          available_models: [`qwen-model-${n}`],
          model_descriptors: [{ id: `qwen-model-${n}`, display_name: `Qwen Model ${n}` }],
        })
      })
      const offlineDemo = makeBackend({
        backend_id: 'offline-demo',
        display_name: 'Offline Demo',
        kind: 'cli',
        brand_key: null,
        dispatch_readiness: 'ready_demo',
        ui_status: { primary: 'ready', sub_badges: [], cooling_down_until_ms: null },
        available_models: ['demo-v1'],
        model_descriptors: [{ id: 'demo-v1', display_name: 'Demo v1' }],
      })
      return [cliCodex, cliAgy, ...bailians, offlineDemo]
    }

    it('never merges ready and unready direct_llm backends with the same display_name and brand_key', () => {
      const readyBailian = makeBackend({
        backend_id: 'b-ready-1',
        display_name: 'Bailian Token Plan',
        kind: 'direct_llm',
        brand_key: 'bailian',
        dispatch_readiness: 'ready_direct',
        available_models: ['qwen-1'],
        model_descriptors: [{ id: 'qwen-1', display_name: 'Qwen 1' }],
      })
      const unreadyBailian = makeBackend({
        backend_id: 'b-unready-1',
        display_name: 'Bailian Token Plan',
        kind: 'direct_llm',
        brand_key: 'bailian',
        dispatch_readiness: 'needs_login',
        ui_status: { primary: 'unauthenticated', sub_badges: [], cooling_down_until_ms: null },
        available_models: ['qwen-2'],
        model_descriptors: [{ id: 'qwen-2', display_name: 'Qwen 2' }],
      })
      const groups = groupCascaderAgents([readyBailian, unreadyBailian])
      expect(groups).toHaveLength(2)
      expect(groups[0].groupKey).toContain('direct:ready:')
      expect(groups[0].backends.map((b) => b.backend_id)).toEqual(['b-ready-1'])
      expect(groups[1].groupKey).toContain('direct:unready:')
      expect(groups[1].backends.map((b) => b.backend_id)).toEqual(['b-unready-1'])
    })

    it('merges 25 Bailian direct_llm backends into 1 row with count 25 & 1 API badge, submits exact #17 backendId, reopens highlighted, keeps offline-demo at bottom, and supports keyboard nav', async () => {
      const backends = buildBailianFixture()
      let selected: RouteTargetSelection = {
        backendId: 'codex',
        modelId: 'gpt-5-codex',
        effort: null,
      }
      const onChange = vi.fn((next: RouteTargetSelection) => {
        selected = next
      })

      const el = await mountNode(
        <RouteTargetCascader
          backends={backends}
          backendId={selected.backendId}
          modelId={selected.modelId}
          effort={selected.effort}
          onChange={onChange}
          variant="field"
        />,
      )

      // Open popover
      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-route-cascader-trigger]')!.click()
      })

      const portal = document.querySelector<HTMLElement>('[data-route-cascader-portal="true"]')!
      expect(portal).not.toBeNull()

      // Left column: codex, agy, 1 grouped Bailian row, and offline-demo in bottom section
      const agentsCol = portal.querySelector<HTMLElement>('[data-cascader-col="agents"]')!
      const bailianRows = agentsCol.querySelectorAll<HTMLButtonElement>(
        '[data-cascader-group="direct:ready:bailian token plan:bailian"]',
      )
      expect(bailianRows).toHaveLength(1)
      const bailianRow = bailianRows[0]
      expect(bailianRow.querySelector('[data-cascader-group-count="25"]')?.textContent).toBe('25')
      expect(bailianRow.querySelectorAll('[data-cascader-group-badge="engines.filterApi"]')).toHaveLength(1)

      // Offline demo stays in bottom dedicated section
      const demoSection = agentsCol.querySelector('[data-cascader-demo-section]')!
      expect(demoSection).not.toBeNull()
      expect(demoSection.querySelector('[data-cascader-agent="offline-demo"]')).not.toBeNull()

      // Click Bailian group row -> middle column lists all 25 models
      await act(async () => {
        bailianRow.click()
      })
      const modelsCol = portal.querySelector<HTMLElement>('[data-cascader-col="models"]')!
      const modelButtons = modelsCol.querySelectorAll<HTMLButtonElement>('[data-cascader-model]')
      expect(modelButtons).toHaveLength(25)

      // Click model #17 -> commits exact #17 backendId and modelId (NEVER primaryBackend!)
      const model17Btn = modelsCol.querySelector<HTMLButtonElement>(
        '[data-cascader-model="bailian-uuid-17:qwen-model-17"]',
      )!
      expect(model17Btn).not.toBeNull()
      await act(async () => {
        model17Btn.click()
      })
      expect(onChange).toHaveBeenCalledTimes(1)
      expect(onChange).toHaveBeenLastCalledWith(
        expect.objectContaining({
          backendId: 'bailian-uuid-17',
          modelId: 'qwen-model-17',
        }),
      )

      // Re-mount with selected #17 and reopen -> Bailian group & model #17 highlighted
      const elReopened = await mountNode(
        <RouteTargetCascader
          backends={backends}
          backendId={selected.backendId}
          modelId={selected.modelId}
          effort={selected.effort}
          onChange={onChange}
          variant="field"
        />,
      )
      await act(async () => {
        elReopened.querySelector<HTMLButtonElement>('[data-route-cascader-trigger]')!.click()
      })
      const portal2 = document.querySelector<HTMLElement>('[data-route-cascader-portal="true"]')!
      const reopenedBailianRow = portal2.querySelector<HTMLButtonElement>(
        '[data-cascader-group="direct:ready:bailian token plan:bailian"]',
      )!
      expect(reopenedBailianRow.getAttribute('aria-selected')).toBe('true')
      expect(reopenedBailianRow.getAttribute('data-cascader-agent')).toBe('bailian-uuid-17')

      const activeModel17 = portal2.querySelector<HTMLButtonElement>(
        '[data-cascader-model="bailian-uuid-17:qwen-model-17"][data-active-model="true"]',
      )
      expect(activeModel17).not.toBeNull()
      expect(activeModel17?.getAttribute('aria-selected')).toBe('true')

      // Keyboard navigation: ArrowDown moves from #17 to #18 in middle column, Enter commits #18!
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))
      })
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      })
      expect(onChange).toHaveBeenCalledTimes(2)
      expect(onChange).toHaveBeenLastCalledWith(
        expect.objectContaining({
          backendId: 'bailian-uuid-18',
          modelId: 'qwen-model-18',
        }),
      )
    })

    it('preserves D72-4b fallback bound to exact member backend when modelId is missing from group models', async () => {
      const backends = buildBailianFixture()
      const onChange = vi.fn()
      const el = await mountNode(
        <RouteTargetCascader
          backends={backends}
          backendId="bailian-uuid-17"
          modelId="qwen-custom-unlisted"
          effort={null}
          onChange={onChange}
          variant="field"
        />,
      )

      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-route-cascader-trigger]')!.click()
      })
      const portal = document.querySelector<HTMLElement>('[data-route-cascader-portal="true"]')!
      const fallbackModelBtn = portal.querySelector<HTMLButtonElement>(
        '[data-cascader-model="bailian-uuid-17:qwen-custom-unlisted"]',
      )!
      expect(fallbackModelBtn).not.toBeNull()
      await act(async () => {
        fallbackModelBtn.click()
      })
      expect(onChange).toHaveBeenCalledWith(
        expect.objectContaining({
          backendId: 'bailian-uuid-17',
          modelId: 'qwen-custom-unlisted',
        }),
      )
    })
  })
})
