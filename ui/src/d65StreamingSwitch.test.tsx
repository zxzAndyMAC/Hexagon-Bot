// D65-UI-STREAM-POLISH Regression Suite (Demo v3.7.3)
// Covers:
// 1. Incremental text_delta accumulation (Chinese + D64 `\n\n` paragraph preservation + stale seq / older attempt_epoch guards)
// 2. turn_completed zero flash-white & zero ghost duplicate bubble handoff in store + ChatMessageList
// 3. Turn 1 load_session vs Turn 2 turn_started race protection
// 4. load_session / refreshSessionSnapshot rejection resilience & queued message auto-relay
// 5. Tauri SelectTurnModel r.rev === expected_rev success (0 error toasts) & UnknownSideEffectInFlight rollback
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type {
  AgentBackendStatus,
  CanonicalSessionSnapshot,
  CommandResponse,
  QueryResponse,
  ResolvedModelSelection,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import { ChatMessageList, type LiveTurnViewModel } from '@/components/chat/ChatMessageList'
import { ChatView } from '@/components/views/ChatView'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ToastHost } from '@/components/ToastHost'
import { getBotReasoningPref, setBotReasoningPref } from '@/lib/botReasoningPrefs'
import { ProtocolErrorException } from '@/transport/client'
import { DemoTransport } from '@/transport/demoTransport'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let demo: DemoTransport

async function setupDemoStore(lang: 'en' | 'zh-CN' = 'en') {
  await i18n.changeLanguage(lang)
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  const sid = useAppStore.getState().activeSessionId ?? useAppStore.getState().sessions[0]!.session_id
  useAppStore.setState({ activeSessionId: sid })
  return sid
}

async function mountNode(node: ReactNode) {
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  host?.remove()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(
      <TooltipProvider delayDuration={0}>
        {node}
        <ToastHost />
      </TooltipProvider>,
    )
  })
  return host
}

async function flushMicrotasks(rounds = 6) {
  await act(async () => {
    for (let i = 0; i < rounds; i += 1) {
      await Promise.resolve()
    }
  })
}

function makeDeferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function makeBackend(
  overrides: Partial<AgentBackendStatus> & { backend_id: string; display_name: string },
): AgentBackendStatus {
  const base = useAppStore.getState().backends[0]!
  return {
    ...base,
    ...overrides,
    ui_status: overrides.ui_status ?? { primary: 'ready', sub_badges: [], cooling_down_until_ms: null },
  }
}

function ConnectedChatList({ sessionId }: { sessionId: string }) {
  const entries = useAppStore((s) => s.snapshots[sessionId]?.entries ?? [])
  const liveTurn = useAppStore((s) => s.liveTurns[sessionId])
  const bots = useAppStore((s) => s.bots)
  return (
    <ChatMessageList
      entries={entries}
      liveTurn={liveTurn}
      sessionId={sessionId}
      isGroupChat={false}
      bots={bots}
      resolveBotAvatar={() => undefined}
      backendDisplayName={(id) => id}
      forcedExpandedCalls={{}}
      highlightedCallId={null}
      resolvingToolApprovalId={null}
      onReply={() => {}}
    />
  )
}

beforeEach(() => {
  localStorage.clear()
})

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  host?.remove()
  host = null
  document.body.innerHTML = ''
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    liveTurns: {},
    queuedMessagesBySession: {},
    sessionErrors: {},
    activeView: 'chat',
  })
})

describe('D65-1: incremental text_delta accumulation & monotonicity guards', () => {
  it('accumulates Chinese incremental text_delta with D64 double-newline paragraphs and rejects stale seq or older attempt_epoch', async () => {
    const sid = await setupDemoStore('zh-CN')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const turnId = 'turn-d65-delta-1'

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-6.3-astra',
      seq: 1,
      timestamp_ms: Date.now(),
    })

    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('')
    expect(useAppStore.getState().sessions.find((s) => s.session_id === sid)?.is_running).toBe(true)

    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 2,
      delta: '第一段：所有权保证内存安全。',
    })
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('第一段：所有权保证内存安全。')

    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 3,
      delta: '\n\n第二段：借用检查在编译期完成，',
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 4,
      delta: '无需运行时垃圾回收。',
    })
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe(
      '第一段：所有权保证内存安全。\n\n第二段：借用检查在编译期完成，无需运行时垃圾回收。',
    )
    expect(useAppStore.getState().liveTurns[sid]?.last_seq).toBe(4)

    // Duplicate & out-of-order seq at same attempt_epoch must be ignored.
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 4,
      delta: 'DUPLICATE_SEQ',
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 2,
      delta: 'STALE_SEQ',
    })
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe(
      '第一段：所有权保证内存安全。\n\n第二段：借用检查在编译期完成，无需运行时垃圾回收。',
    )

    // Higher attempt_epoch resets text cleanly; older attempt_epoch afterwards must be rejected even with higher seq.
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 2,
      seq: 1,
      delta: '切换后新世代输出。',
    })
    expect(useAppStore.getState().liveTurns[sid]?.attempt_epoch).toBe(2)
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('切换后新世代输出。')

    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 99,
      delta: 'OLDER_EPOCH_MUST_DROP',
    })
    expect(useAppStore.getState().liveTurns[sid]?.attempt_epoch).toBe(2)
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('切换后新世代输出。')
  })
})

describe('D65-2: turn_completed zero flash-white & zero ghost duplicate bubble', () => {
  it('keeps liveTurn visible while load_session is pending, deduplicates simultaneous persisted+live state to 1 bubble, and clears liveTurn in finally', async () => {
    const sid = await setupDemoStore('zh-CN')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const turnId = 'turn-d65-handoff'
    const fullText = '流式首句。\n\n流式次句完成。'

    const baseSnap = useAppStore.getState().snapshots[sid]!
    const baseEntries: TimelineEntry[] = [
      {
        seq: 1,
        session_id: sid,
        timestamp_ms: Date.now() - 2000,
        kind: {
          kind: 'user_message',
          text: '请简述 Rust 所有权',
          mentions: [],
          attachments: [],
        },
      },
    ]
    const initialSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 1,
      entries: baseEntries,
      summary: { ...baseSnap.summary, is_running: false },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: { ...s.snapshots, [sid]: initialSnap },
      }))
    })

    const el = await mountNode(<ConnectedChatList sessionId={sid} />)

    // Stream live turn
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: turnId,
        bot_id: botId,
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        seq: 1,
        timestamp_ms: Date.now(),
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'text_delta',
        session_id: sid,
        turn_id: turnId,
        bot_id: botId,
        attempt_epoch: 1,
        seq: 2,
        delta: fullText,
      })
    })

    expect(el.querySelectorAll('[data-slot="live-turn"]').length).toBe(1)
    expect(el.querySelectorAll('[data-entry-kind="assistant_message"]').length).toBe(0)
    expect(el.querySelector('[data-slot="live-turn"]')?.textContent).toContain('流式次句完成。')

    // Defer load_session so we can observe the exact post-turn_completed pre-snapshot window
    const deferredLoad = makeDeferred<QueryResponse>()
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'load_session' && req.session_id === sid) {
        return deferredLoad.promise
      }
      return origQuery(req)
    })

    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sid,
        turn_id: turnId,
        bot_id: botId,
        attempt_epoch: 1,
        seq: 3,
        committed_seq: 2,
        active_generation_ms: 420,
        output_tokens: 32,
        live_tok_per_sec: 48,
      })
    })

    // Zero flash-white: session is no longer running, yet liveTurn stays rendered until snapshot returns
    expect(useAppStore.getState().sessions.find((s) => s.session_id === sid)?.is_running).toBe(false)
    expect(useAppStore.getState().liveTurns[sid]?.turn_id).toBe(turnId)
    expect(el.querySelectorAll('[data-slot="live-turn"]').length).toBe(1)
    expect(el.querySelector('[data-slot="live-turn"]')?.textContent).toContain('流式次句完成。')

    // Intermediate state check: both persisted assistant_message(turnId) AND liveTurn(turnId) present -> ONLY 1 bubble rendered!
    const persistedEntry: TimelineEntry = {
      seq: 2,
      session_id: sid,
      timestamp_ms: Date.now(),
      kind: {
        kind: 'assistant_message',
        turn_id: turnId,
        bot_id: botId,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        attempt_epoch: 1,
        text: fullText,
        reasoning_summary: null,
        tool_receipts: [],
        routing_rationale: null,
      },
    }
    const persistedSnap: CanonicalSessionSnapshot = {
      ...initialSnap,
      head_seq: 2,
      entries: [...baseEntries, persistedEntry],
      summary: { ...initialSnap.summary, is_running: false },
    }
    const liveVm: LiveTurnViewModel = {
      turn_id: turnId,
      attempt_epoch: 1,
      bot_id: botId,
      backend_id: 'agy',
      model_id: 'gemini-4-neon',
      reasoning: '',
      reasoning_elapsed_ms: 0,
      live_tok_per_sec: null,
      tool_receipts: [],
      text: fullText,
    }

    const dedupHost = document.createElement('div')
    document.body.appendChild(dedupHost)
    const dedupRoot = createRoot(dedupHost)
    try {
      await act(async () => {
        dedupRoot.render(
          <TooltipProvider delayDuration={0}>
            <ChatMessageList
              entries={persistedSnap.entries}
              liveTurn={liveVm}
              sessionId={sid}
              isGroupChat={false}
              bots={useAppStore.getState().bots}
              resolveBotAvatar={() => undefined}
              backendDisplayName={(id) => id}
              forcedExpandedCalls={{}}
              highlightedCallId={null}
              resolvingToolApprovalId={null}
              onReply={() => {}}
            />
          </TooltipProvider>,
        )
      })
      expect(dedupHost.querySelectorAll('[data-entry-kind="assistant_message"]').length).toBe(1)
      expect(dedupHost.querySelectorAll('[data-slot="live-turn"]').length).toBe(0)
    } finally {
      await act(async () => dedupRoot.unmount())
      dedupHost.remove()
    }

    // Resolve deferred load_session -> snapshot updates & .finally() removes liveTurns[sid]
    deferredLoad.resolve({ op: 'session_loaded', snapshot: persistedSnap })
    await flushMicrotasks()
    querySpy.mockRestore()

    expect(useAppStore.getState().liveTurns[sid]).toBeUndefined()
    expect(el.querySelectorAll('[data-entry-kind="assistant_message"]').length).toBe(1)
    expect(el.querySelectorAll('[data-slot="live-turn"]').length).toBe(0)
    expect(el.querySelector('[data-entry-kind="assistant_message"]')?.textContent).toContain('流式次句完成。')
  })
})

describe('D65-3: Turn 1 load_session vs Turn 2 race protection', () => {
  it('does not delete Turn 2 liveTurn or clobber is_running when Turn 1 load_session finishes after Turn 2 starts', async () => {
    const sid = await setupDemoStore('en')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const turn1 = 'turn-d65-race-1'
    const turn2 = 'turn-d65-race-2'

    // Enqueue a message so we can also confirm Turn 1's .finally() does not prematurely relay while Turn 2 is active
    useAppStore.getState().enqueueComposerMessage(sid, 'should wait until turn 2 finishes')

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: turn1,
      bot_id: botId,
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-6.3-astra',
      seq: 1,
      timestamp_ms: Date.now(),
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turn1,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 2,
      delta: 'Turn 1 output',
    })

    const deferredLoad = makeDeferred<QueryResponse>()
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'load_session' && req.session_id === sid) {
        return deferredLoad.promise
      }
      return origQuery(req)
    })
    const cmdSpy = vi.spyOn(demo, 'command')

    // Turn 1 completes -> load_session starts and stays pending
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_completed',
      session_id: sid,
      turn_id: turn1,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 3,
      committed_seq: 10,
      active_generation_ms: 200,
      output_tokens: 10,
      live_tok_per_sec: 50,
    })

    // Turn 2 starts immediately while Turn 1's load_session is still pending
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: turn2,
      bot_id: botId,
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-6.3-astra',
      seq: 1,
      timestamp_ms: Date.now(),
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turn2,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 2,
      delta: 'Turn 2 live stream',
    })

    // A stale duplicate turn_completed for Turn 1 must NOT clobber Turn 2's is_running
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_completed',
      session_id: sid,
      turn_id: turn1,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 4,
      committed_seq: 10,
      active_generation_ms: 200,
      output_tokens: 10,
      live_tok_per_sec: 50,
    })
    expect(useAppStore.getState().sessions.find((s) => s.session_id === sid)?.is_running).toBe(true)

    // Now resolve Turn 1's load_session and flush .finally()
    const snap = useAppStore.getState().snapshots[sid]!
    deferredLoad.resolve({ op: 'session_loaded', snapshot: snap })
    await flushMicrotasks()

    expect(useAppStore.getState().liveTurns[sid]?.turn_id).toBe(turn2)
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('Turn 2 live stream')
    expect(cmdSpy.mock.calls.some((c) => c[0].op === 'send_message')).toBe(false)

    querySpy.mockRestore()
    cmdSpy.mockRestore()
  })
})

describe('D65-4: load_session failure resilience & queued message auto-relay', () => {
  it('clears old liveTurn in finally and relays queued message when load_session rejects without unhandled rejection', async () => {
    const sid = await setupDemoStore('en')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const turnId = 'turn-d65-load-fail'

    const unhandled: unknown[] = []
    const onUnhandled = (ev: PromiseRejectionEvent) => {
      unhandled.push(ev.reason)
    }
    window.addEventListener('unhandledrejection', onUnhandled)

    try {
      useAppStore.getState().enqueueComposerMessage(sid, 'queued follow-up after load failure')

      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: turnId,
        bot_id: botId,
        attempt_epoch: 1,
        backend_id: 'codex',
        model_id: 'gpt-6.3-astra',
        seq: 1,
        timestamp_ms: Date.now(),
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'text_delta',
        session_id: sid,
        turn_id: turnId,
        bot_id: botId,
        attempt_epoch: 1,
        seq: 2,
        delta: 'Partial before load_session error',
      })

      const origQuery = demo.query.bind(demo)
      let failNextLoad = true
      const querySpy = vi.spyOn(demo, 'query').mockImplementation((req) => {
        if (req.op === 'load_session' && req.session_id === sid && failNextLoad) {
          failNextLoad = false
          return Promise.reject(new Error('simulated_load_session_failure'))
        }
        return origQuery(req)
      })
      const sendPayloads: string[] = []
      const origCmd = demo.command.bind(demo)
      const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
        if (req.op === 'send_message') {
          sendPayloads.push(req.text)
          return {
            op: 'message_accepted',
            session_id: req.session_id,
            user_entry_seq: 99,
            dispatched_turn_ids: ['turn-relayed-1'],
          }
        }
        return origCmd(req)
      })

      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sid,
        turn_id: turnId,
        bot_id: botId,
        attempt_epoch: 1,
        seq: 3,
        committed_seq: 12,
        active_generation_ms: 150,
        output_tokens: 12,
        live_tok_per_sec: 40,
      })

      await flushMicrotasks(10)

      expect(useAppStore.getState().liveTurns[sid]).toBeUndefined()
      expect(sendPayloads).toEqual(['queued follow-up after load failure'])
      expect(useAppStore.getState().queuedMessagesBySession[sid] ?? []).toEqual([])
      expect(unhandled).toEqual([])

      // Also verify direct refreshSessionSnapshot rejection is swallowed by .catch(() => undefined) and still executes .finally()
      const turnId2 = 'turn-d65-direct-reject'
      const origRefresh = useAppStore.getState().refreshSessionSnapshot
      useAppStore.setState({
        refreshSessionSnapshot: vi.fn().mockRejectedValue(new Error('direct_refresh_rejection')),
      })
      useAppStore.getState().enqueueComposerMessage(sid, 'queued follow-up after direct rejection')
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: turnId2,
        bot_id: botId,
        attempt_epoch: 1,
        backend_id: 'codex',
        model_id: 'gpt-6.3-astra',
        seq: 1,
        timestamp_ms: Date.now(),
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sid,
        turn_id: turnId2,
        bot_id: botId,
        attempt_epoch: 1,
        seq: 2,
        committed_seq: 13,
        active_generation_ms: 120,
        output_tokens: 8,
        live_tok_per_sec: 35,
      })

      await flushMicrotasks(10)

      expect(useAppStore.getState().liveTurns[sid]).toBeUndefined()
      expect(sendPayloads).toEqual([
        'queued follow-up after load failure',
        'queued follow-up after direct rejection',
      ])
      expect(unhandled).toEqual([])

      useAppStore.setState({ refreshSessionSnapshot: origRefresh })
      querySpy.mockRestore()
      cmdSpy.mockRestore()
    } finally {
      window.removeEventListener('unhandledrejection', onUnhandled)
    }
  })
})

describe('D65-5: Tauri SelectTurnModel r.rev === expected_rev success & UnknownSideEffectInFlight rollback', () => {
  it('updates activeModelSelectionBySession with 0 error toasts on r.rev === expected_rev and rolls back cleanly on Command outcome unconfirmed', async () => {
    const sid = await setupDemoStore('en')
    Object.defineProperty(demo, 'mode', { value: 'tauri', configurable: true })

    const demoBackend = makeBackend({
      backend_id: 'offline-demo',
      brand_key: 'demo',
      display_name: 'Offline demo',
      available_models: ['offline/demo'],
      model_descriptors: [
        {
          id: 'offline/demo',
          display_name: 'Offline demo',
          effort_spec: { kind: 'unsupported' },
        },
      ],
    })
    const codexBackend = makeBackend({
      backend_id: 'codex',
      brand_key: 'codex',
      display_name: 'Codex',
      available_models: ['gpt-6.3-astra'],
      model_descriptors: [
        {
          id: 'gpt-6.3-astra',
          display_name: 'GPT-6.3-Astra',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high'], default_value: 'medium' },
        },
      ],
    })
    const agyBackend = makeBackend({
      backend_id: 'agy',
      brand_key: 'antigravity',
      display_name: 'Antigravity',
      available_models: ['gemini-4-neon'],
      model_descriptors: [
        {
          id: 'gemini-4-neon',
          display_name: 'Gemini Neon',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high', 'max'], default_value: 'high' },
        },
      ],
    })

    const botA = useAppStore.getState().bots[0]!
    const initialSlots = [
      {
        backend_id: 'codex',
        model_id: 'gpt-6.3-astra',
        effort: 'medium',
        permission_profile: null,
        health: { kind: 'ready' as const },
      },
    ]
    await act(async () => {
      await demo.command({
        op: 'upsert_fallback_chain',
        chain_id: null,
        name: 'D65 Dedicated Chain',
        shared: false,
        slots: initialSlots,
      })
    })
    const chainsRes = await demo.query({ op: 'list_fallback_chains' })
    const createdChain =
      chainsRes.op === 'fallback_chain_list'
        ? chainsRes.chains.find((c) => c.name === 'D65 Dedicated Chain')!
        : useAppStore.getState().fallbackChains[0]!

    const initialSelection: ResolvedModelSelection = {
      session_id: sid,
      bot_id: botA.bot_id,
      rev: createdChain.updated_at_ms,
      saved_backend_id: 'codex',
      saved_model_id: 'gpt-6.3-astra',
      saved_effort: 'medium',
      next_turn_backend_id: 'codex',
      next_turn_model_id: 'gpt-6.3-astra',
      next_turn_effort: 'medium',
      active_backend_id: null,
      active_model_id: null,
      active_effort: null,
      applied_policy: 'next_turn_only',
      resolved_at_ms: createdChain.updated_at_ms,
    }
    setBotReasoningPref(botA.bot_id, { backendId: 'codex', modelId: 'gpt-6.3-astra', effort: 'medium' })

    await act(async () => {
      useAppStore.setState((s) => ({
        backends: [demoBackend, codexBackend, agyBackend],
        fallbackChains: [
          ...s.fallbackChains.filter((c) => c.chain_id !== createdChain.chain_id),
          createdChain,
        ],
        bots: s.bots.map((b) =>
          b.bot_id === botA.bot_id ? { ...b, fallback_chain_id: createdChain.chain_id } : b,
        ),
        activeModelSelectionBySession: { [sid]: initialSelection },
        reasoningEffortBySession: { ...s.reasoningEffortBySession, [sid]: 'medium' },
        overrideBackendBySession: { ...s.overrideBackendBySession, [sid]: null },
        toasts: [],
      }))
    })

    const origCmd = demo.command.bind(demo)
    let observedExpectedRev: number | null = null
    let observedPolicy: string | null = null
    const successSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'select_turn_model') {
        observedExpectedRev = req.expected_rev
        observedPolicy = req.policy
        // Mirror real hex-daemon D65 contract: r.rev === expected_rev (chain.updated_at_ms)
        const resolution: ResolvedModelSelection = {
          session_id: req.session_id,
          bot_id: req.bot_id,
          rev: req.expected_rev,
          saved_backend_id: req.backend_id,
          saved_model_id: req.model_id,
          saved_effort: req.effort ?? null,
          next_turn_backend_id: req.backend_id,
          next_turn_model_id: req.model_id,
          next_turn_effort: req.effort ?? null,
          active_backend_id: null,
          active_model_id: null,
          active_effort: null,
          applied_policy: req.policy,
          resolved_at_ms: req.expected_rev,
        }
        return { op: 'turn_model_selected', resolution, handoff: null }
      }
      return origCmd(req)
    })

    const chatEl = await mountNode(<ChatView />)

    // Step A: Switch to Antigravity / Gemini Neon / low with r.rev === expected_rev
    await act(async () => {
      chatEl.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
    })
    const portal1 = document.querySelector<HTMLElement>('[data-slot="backend-popover"]')!
    await act(async () => {
      portal1.querySelector<HTMLButtonElement>('[data-cascader-agent="agy"]')!.click()
    })
    await act(async () => {
      portal1.querySelector<HTMLButtonElement>('[data-cascader-effort="low"]')!.click()
    })
    successSpy.mockRestore()

    const stateAfterSuccess = useAppStore.getState()
    const updatedChain = stateAfterSuccess.fallbackChains.find((c) => c.chain_id === createdChain.chain_id)!
    const settledSelection = stateAfterSuccess.activeModelSelectionBySession[sid]!
    expect(observedPolicy).toBe('next_turn_only')
    expect(observedExpectedRev).toBe(updatedChain.updated_at_ms)
    expect(settledSelection.rev).toBe(observedExpectedRev)
    expect(settledSelection).toMatchObject({
      next_turn_backend_id: 'agy',
      next_turn_model_id: 'gemini-4-neon',
      next_turn_effort: 'low',
      applied_policy: 'next_turn_only',
    })
    expect(stateAfterSuccess.toasts.filter((t) => t.tone === 'err')).toEqual([])

    // Step B: Switch to Codex / GPT-6.3-Astra / high fails with UnknownSideEffectInFlight ("Command outcome unconfirmed")
    const failureOps: string[] = []
    const failureSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      failureOps.push(req.op)
      if (req.op === 'select_turn_model') {
        throw new ProtocolErrorException({
          code: 'unknown_side_effect_in_flight',
          message: 'Command outcome unconfirmed',
          retryable: false,
          recovery_action: {
            kind: 'inspect_unknown_side_effect',
            session_id: req.session_id,
            turn_id: 'turn-unconfirmed',
          },
        })
      }
      return origCmd(req)
    })

    await act(async () => {
      chatEl.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
    })
    const portal2 = document.querySelector<HTMLElement>('[data-slot="backend-popover"]')!
    await act(async () => {
      portal2.querySelector<HTMLButtonElement>('[data-cascader-agent="codex"]')!.click()
    })
    await act(async () => {
      portal2.querySelector<HTMLButtonElement>('[data-cascader-effort="high"]')!.click()
    })
    failureSpy.mockRestore()

    expect(failureOps).toEqual(['upsert_fallback_chain', 'select_turn_model', 'upsert_fallback_chain'])
    const stateAfterRollback = useAppStore.getState()
    const rolledBackChain = stateAfterRollback.fallbackChains.find((c) => c.chain_id === createdChain.chain_id)!
    expect(rolledBackChain.slots[0]).toMatchObject({
      backend_id: 'agy',
      model_id: 'gemini-4-neon',
      effort: 'low',
    })
    expect(stateAfterRollback.activeModelSelectionBySession[sid]).toEqual(settledSelection)
    expect(stateAfterRollback.reasoningEffortBySession[sid]).toBe('low')
    expect(getBotReasoningPref(botA.bot_id)).toMatchObject({
      backendId: 'agy',
      modelId: 'gemini-4-neon',
      effort: 'low',
    })
  })
})

describe('D65-6 (R1 B1a): steerActiveTurn vs turn_completed deadlock & stale steer-marker guards', () => {
  it('drains queued_after_active strictly once when steer_turn resolves before slow load_session, and 0 times for unknown disposition', async () => {
    const sid = await setupDemoStore('en')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const turn1 = 'turn-b1a-queued'

    const queuedItem = useAppStore.getState().enqueueComposerMessage(sid, 'steered follow-up prompt')!
    expect(queuedItem).not.toBeNull()

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: turn1,
      bot_id: botId,
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-6.3-astra',
      seq: 1,
      timestamp_ms: Date.now(),
    })

    const deferredLoad = makeDeferred<QueryResponse>()
    const deferredSteer = makeDeferred<CommandResponse>()
    let deferNextLoad = true
    const origQuery = demo.query.bind(demo)
    const origCmd = demo.command.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'load_session' && req.session_id === sid && deferNextLoad) {
        deferNextLoad = false
        return deferredLoad.promise
      }
      return origQuery(req)
    })
    const sendPayloads: string[] = []
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'steer_turn') {
        return deferredSteer.promise
      }
      if (req.op === 'send_message') {
        sendPayloads.push(req.text)
        return {
          op: 'message_accepted',
          session_id: req.session_id,
          user_entry_seq: 101,
          dispatched_turn_ids: ['turn-b1a-relayed'],
        }
      }
      return origCmd(req)
    })

    // Start in-flight steer_turn on T1
    const steerPromise = useAppStore
      .getState()
      .steerActiveTurn(sid, turn1, 'steered follow-up prompt', { queueItemId: queuedItem.id })

    // Emit turn_completed(T1) while steer_turn is still in flight -> liveTurns[sid] synchronously cleared
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_completed',
      session_id: sid,
      turn_id: turn1,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 2,
      committed_seq: 10,
      active_generation_ms: 200,
      output_tokens: 15,
      live_tok_per_sec: 45,
    })
    expect(useAppStore.getState().liveTurns[sid]).toBeUndefined()

    // Resolve steer_turn BEFORE load_session resolves -> must trigger send_message strictly 1 time (zero deadlock)
    deferredSteer.resolve({
      op: 'turn_steered',
      session_id: sid,
      turn_id: turn1,
      disposition: 'queued_after_active',
      steer_seq: null,
      reason: null,
    })
    await act(async () => {
      await steerPromise
    })
    await flushMicrotasks(10)
    expect(sendPayloads).toEqual(['steered follow-up prompt'])

    // Now resolve deferred load_session and flush .finally() -> must remain strictly 1 send (zero duplicate)
    const snap = useAppStore.getState().snapshots[sid]!
    deferredLoad.resolve({ op: 'session_loaded', snapshot: snap })
    await flushMicrotasks(10)
    expect(sendPayloads).toEqual(['steered follow-up prompt'])

    // Control case: disposition === 'unknown' -> strictly 0 send_message calls both before and after load_session
    const turnUnknown = 'turn-b1a-unknown'
    const unknownItem = useAppStore.getState().enqueueComposerMessage(sid, 'unknown disposition prompt')!
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: turnUnknown,
      bot_id: botId,
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-6.3-astra',
      seq: 1,
      timestamp_ms: Date.now(),
    })

    const deferredLoadUnknown = makeDeferred<QueryResponse>()
    const deferredSteerUnknown = makeDeferred<CommandResponse>()
    querySpy.mockImplementation((req) => {
      if (req.op === 'load_session' && req.session_id === sid) {
        return deferredLoadUnknown.promise
      }
      return origQuery(req)
    })
    const unknownSendPayloads: string[] = []
    cmdSpy.mockImplementation(async (req) => {
      if (req.op === 'steer_turn') return deferredSteerUnknown.promise
      if (req.op === 'send_message') {
        unknownSendPayloads.push(req.text)
        return {
          op: 'message_accepted',
          session_id: req.session_id,
          user_entry_seq: 102,
          dispatched_turn_ids: ['turn-b1a-never'],
        }
      }
      return origCmd(req)
    })

    const steerUnknownPromise = useAppStore
      .getState()
      .steerActiveTurn(sid, turnUnknown, 'unknown disposition prompt', { queueItemId: unknownItem.id })
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_completed',
      session_id: sid,
      turn_id: turnUnknown,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 2,
      committed_seq: 11,
      active_generation_ms: 150,
      output_tokens: 10,
      live_tok_per_sec: 40,
    })
    deferredSteerUnknown.resolve({
      op: 'turn_steered',
      session_id: sid,
      turn_id: turnUnknown,
      disposition: 'unknown',
      steer_seq: null,
      reason: 'outcome_unknown',
    })
    await act(async () => {
      await steerUnknownPromise
    })
    await flushMicrotasks(10)
    expect(unknownSendPayloads).toEqual([])

    deferredLoadUnknown.resolve({ op: 'session_loaded', snapshot: snap })
    await flushMicrotasks(10)
    expect(unknownSendPayloads).toEqual([])

    querySpy.mockRestore()
    cmdSpy.mockRestore()
  })

  it('does not pollute steer completion marker or delete Turn 2 liveTurn when stale turn_completed(T1) arrives during Turn 2 steering', async () => {
    const sid = await setupDemoStore('en')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const turn1 = 'turn-b1a-stale-1'
    const turn2 = 'turn-b1a-active-2'

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: turn2,
      bot_id: botId,
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-6.3-astra',
      seq: 1,
      timestamp_ms: Date.now(),
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turn2,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 2,
      delta: 'Turn 2 streaming',
    })

    const deferredSteer = makeDeferred<CommandResponse>()
    const origCmd = demo.command.bind(demo)
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'steer_turn') return deferredSteer.promise
      return origCmd(req)
    })

    const steerPromise = useAppStore.getState().steerActiveTurn(sid, turn2, 'nudge turn 2')

    // Stale turn_completed for T1 arrives while T2 is active and being steered
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_completed',
      session_id: sid,
      turn_id: turn1,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 9,
      committed_seq: 5,
      active_generation_ms: 100,
      output_tokens: 5,
      live_tok_per_sec: 30,
    })

    expect(useAppStore.getState().liveTurns[sid]?.turn_id).toBe(turn2)
    expect(useAppStore.getState().liveTurns[sid]?.status).toBe('streaming')
    expect(useAppStore.getState().consumeCompletedWhileSteering(sid, turn1)).toBe(false)
    expect(useAppStore.getState().consumeCompletedWhileSteering(sid, turn2)).toBe(false)

    deferredSteer.resolve({
      op: 'turn_steered',
      session_id: sid,
      turn_id: turn2,
      disposition: 'injected',
      steer_seq: 3,
      reason: null,
    })
    await act(async () => {
      await steerPromise
    })
    await flushMicrotasks(8)

    expect(useAppStore.getState().liveTurns[sid]?.turn_id).toBe(turn2)
    cmdSpy.mockRestore()
  })
})

describe('D65-7 (R1 B1b): completed-window liveTurn status guards cancelActiveTurn and switchTurnBackend', () => {
  it('marks liveTurn status as completed while load_session is pending, suppresses cancel_turn, and passes turn_id null to switch_turn_backend', async () => {
    const sid = await setupDemoStore('en')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const turnId = 'turn-b1b-completed-window'

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      backend_id: 'codex',
      model_id: 'gpt-6.3-astra',
      seq: 1,
      timestamp_ms: Date.now(),
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 2,
      delta: 'Completed text awaiting snapshot',
    })

    const deferredLoad = makeDeferred<QueryResponse>()
    const origQuery = demo.query.bind(demo)
    const origCmd = demo.command.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'load_session' && req.session_id === sid) {
        return deferredLoad.promise
      }
      return origQuery(req)
    })
    const cancelCalls: string[] = []
    const switchTurnIds: Array<string | null> = []
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'cancel_turn') {
        cancelCalls.push(req.turn_id)
      }
      if (req.op === 'switch_turn_backend') {
        switchTurnIds.push(req.turn_id ?? null)
        return {
          op: 'turn_backend_switched',
          session_id: req.session_id,
          bot_id: req.bot_id,
          new_attempt_epoch: null,
          applied_policy: req.policy,
        }
      }
      return origCmd(req)
    })

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_completed',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 3,
      committed_seq: 20,
      active_generation_ms: 250,
      output_tokens: 20,
      live_tok_per_sec: 50,
    })

    expect(useAppStore.getState().liveTurns[sid]?.turn_id).toBe(turnId)
    expect(useAppStore.getState().liveTurns[sid]?.status).toBe('completed')

    const cancelled = await useAppStore.getState().cancelActiveTurn(sid)
    expect(cancelled).toBe(true)
    expect(cancelCalls).toEqual([])

    await useAppStore
      .getState()
      .switchTurnBackend(sid, botId, 'agy', 'gemini-4-neon', 'next_turn_only')
    expect(switchTurnIds).toEqual([null])

    const snap = useAppStore.getState().snapshots[sid]!
    deferredLoad.resolve({ op: 'session_loaded', snapshot: snap })
    await flushMicrotasks(8)
    expect(useAppStore.getState().liveTurns[sid]).toBeUndefined()

    querySpy.mockRestore()
    cmdSpy.mockRestore()
  })
})

describe('D65-8 (R1 N1): bounded 1-shot retry for stale-coalesced inFlightSnapshotRefreshes', () => {
  it('re-fetches snapshot once when turn_completed coalesces onto an older in-flight load_session, keeping liveTurn visible until fresh snapshot lands', async () => {
    const sid = await setupDemoStore('zh-CN')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const turnId = 'turn-n1-stale-coalesce'
    const fullText = '最终提交的助手回复。'

    const baseSnap = useAppStore.getState().snapshots[sid]!
    const staleSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 1,
      entries: [
        {
          seq: 1,
          session_id: sid,
          timestamp_ms: Date.now() - 1000,
          kind: {
            kind: 'user_message',
            text: '测试 N1 合并刷新',
            mentions: [],
            attachments: [],
          },
        },
      ],
      summary: { ...baseSnap.summary, is_running: true },
    }
    const freshSnap: CanonicalSessionSnapshot = {
      ...staleSnap,
      head_seq: 2,
      entries: [
        ...staleSnap.entries,
        {
          seq: 2,
          session_id: sid,
          timestamp_ms: Date.now(),
          kind: {
            kind: 'assistant_message',
            turn_id: turnId,
            bot_id: botId,
            backend_id: 'agy',
            model_id: 'gemini-4-neon',
            attempt_epoch: 1,
            text: fullText,
            reasoning_summary: null,
            tool_receipts: [],
            routing_rationale: null,
          },
        },
      ],
      summary: { ...baseSnap.summary, is_running: false },
    }

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      backend_id: 'agy',
      model_id: 'gemini-4-neon',
      seq: 1,
      timestamp_ms: Date.now(),
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 2,
      delta: fullText,
    })

    const deferredStale = makeDeferred<QueryResponse>()
    const deferredFresh = makeDeferred<QueryResponse>()
    let loadCalls = 0
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'load_session' && req.session_id === sid) {
        loadCalls += 1
        return loadCalls === 1 ? deferredStale.promise : deferredFresh.promise
      }
      return origQuery(req)
    })

    // Start an earlier in-flight refreshSessionSnapshot before turn_completed arrives
    const staleRefreshPromise = useAppStore.getState().refreshSessionSnapshot(sid)
    expect(loadCalls).toBe(1)

    // turn_completed coalesces onto the in-flight stale refresh
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_completed',
      session_id: sid,
      turn_id: turnId,
      bot_id: botId,
      attempt_epoch: 1,
      seq: 3,
      committed_seq: 2,
      active_generation_ms: 300,
      output_tokens: 18,
      live_tok_per_sec: 55,
    })
    expect(loadCalls).toBe(1)
    expect(useAppStore.getState().liveTurns[sid]?.status).toBe('completed')

    // Resolve stale refresh -> N1 detects head_seq(1) < committed_seq(2) & missing turnId -> triggers 2nd load_session
    deferredStale.resolve({ op: 'session_loaded', snapshot: staleSnap })
    await act(async () => {
      await staleRefreshPromise
    })
    await flushMicrotasks(6)

    expect(loadCalls).toBe(2)
    // liveTurn must remain visible across the stale response while the 1-shot retry is in flight
    expect(useAppStore.getState().liveTurns[sid]?.turn_id).toBe(turnId)
    expect(useAppStore.getState().liveTurns[sid]?.status).toBe('completed')

    // Resolve fresh snapshot -> liveTurn clears cleanly and persisted assistant_message is present
    deferredFresh.resolve({ op: 'session_loaded', snapshot: freshSnap })
    await flushMicrotasks(8)

    expect(loadCalls).toBe(2)
    expect(useAppStore.getState().liveTurns[sid]).toBeUndefined()
    expect(
      useAppStore
        .getState()
        .snapshots[sid]?.entries.some(
          (e) => e.kind.kind === 'assistant_message' && e.kind.turn_id === turnId,
        ),
    ).toBe(true)

    querySpy.mockRestore()
  })
})
