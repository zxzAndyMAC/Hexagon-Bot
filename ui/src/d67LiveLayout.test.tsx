// D67-UI-LIVE-LAYOUT-FIX Regression Suite
// Covers:
// 1. Screenshot #1: single persisted user("你好") + liveTurn("正在思考...") strict normal-flow ordering
// 2. Screenshot #2: user1 -> assistant1 (with action bar) -> user2("你能干什么?") -> liveTurn strict order (0 inversion)
// 3. Screenshot #4: tall multiline assistant bubble followed by StructuredErrorCard (0 occlusion, flex partitioning)
// 4. Long virtualized list (> CHAT_VIRTUALIZE_THRESHOLD): stable Footer LiveTurn without remounting on text_delta
// 5. Symptom #3: overflow-anchor: none, monotonic zero-jitter stick-to-bottom, user scroll-up yields cleanly (ChatView + SplitChatPane)
// 6. D65 handoff compatibility: zero ghost duplicate and zero flash on streaming -> persisted transition
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type {
  Bot,
  CanonicalSessionSnapshot,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import {
  CHAT_VIRTUALIZE_THRESHOLD,
  ChatMessageList,
  type LiveTurnViewModel,
} from '@/components/chat/ChatMessageList'
import { SplitChatPane } from '@/components/chat/SplitChatPane'
import { ChatView } from '@/components/views/ChatView'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport } from '@/transport/demoTransport'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let demo: DemoTransport

function makeUserEntry(sessionId: string, seq: number, text: string, timestampMs = 1765700000000 + seq * 60_000): TimelineEntry {
  return {
    session_id: sessionId,
    seq,
    timestamp_ms: timestampMs,
    kind: {
      kind: 'user_message',
      text,
      mentions: [],
      attachments: [],
    },
  }
}

function makeAssistantEntry(
  sessionId: string,
  seq: number,
  turnId: string,
  botId: string,
  text: string,
  timestampMs = 1765700000000 + seq * 60_000,
): TimelineEntry {
  return {
    session_id: sessionId,
    seq,
    timestamp_ms: timestampMs,
    kind: {
      kind: 'assistant_message',
      turn_id: turnId,
      bot_id: botId,
      backend_id: 'agy',
      model_id: 'gemini-4-neon',
      attempt_epoch: 1,
      text,
      reasoning_summary: null,
      tool_receipts: [],
      routing_rationale: null,
    },
  }
}

function makeLiveTurn(botId: string, overrides: Partial<LiveTurnViewModel> = {}): LiveTurnViewModel {
  return {
    turn_id: 'turn-live-d67',
    attempt_epoch: 1,
    bot_id: botId,
    backend_id: 'agy',
    model_id: 'gemini-4-neon',
    reasoning: '',
    reasoning_elapsed_ms: 0,
    live_tok_per_sec: null,
    tool_receipts: [],
    text: '',
    ...overrides,
  }
}

function isStrictlyBefore(a: Node, b: Node): boolean {
  return Boolean(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING)
}

async function setupDemoStore(lang: 'en' | 'zh-CN' = 'zh-CN') {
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
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

async function flushMicrotasks(rounds = 4) {
  await act(async () => {
    for (let i = 0; i < rounds; i += 1) {
      await Promise.resolve()
    }
  })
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

describe('D67-1 & D67-2: Normal-flow chronological order & zero horizontal overlap (Screenshots #1 & #2)', () => {
  it('renders single persisted user("你好") strictly before active liveTurn("正在思考...") in pure normal flow with padding spacing', async () => {
    const sid = await setupDemoStore('zh-CN')
    const bots: Bot[] = useAppStore.getState().bots
    const botId = bots[0]!.bot_id
    const entries = [makeUserEntry(sid, 1, '你好')]
    const liveTurn = makeLiveTurn(botId, { text: '' })

    const el = await mountNode(
      <div data-slot="chat-scroll-region" className="min-h-0 flex-1 overflow-y-auto" style={{ height: '500px', overflowAnchor: 'none' }}>
        <ChatMessageList
          entries={entries}
          liveTurn={liveTurn}
          sessionId={sid}
          isGroupChat={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>,
    )

    const list = el.querySelector<HTMLElement>('[data-slot="chat-message-list"]')!
    expect(list.getAttribute('data-virtualized')).toBe('false')
    expect(list.querySelector('[data-virtuoso-scroller]')).toBeNull()
    expect(list.style.overflowAnchor).toBe('none')

    const userRow = list.querySelector<HTMLElement>('[data-entry-seq="1"][data-entry-kind="user_message"]')!
    const liveRow = list.querySelector<HTMLElement>('[data-slot="live-turn"]')!
    expect(userRow).not.toBeNull()
    expect(liveRow).not.toBeNull()
    expect(isStrictlyBefore(userRow, liveRow)).toBe(true)
    expect(userRow.className).toContain('w-full')
    expect(liveRow.className).toContain('w-full')
    expect(liveRow.className).toContain('pt-6')
    expect(liveRow.className).not.toContain('mt-6')
    expect(liveRow.textContent).toContain('正在思考')
  })

  it('maintains strict user1 < assistant1 (incl. action bar) < user2("你能干什么?") < liveTurn DOM order with zero inversion', async () => {
    const sid = await setupDemoStore('zh-CN')
    const bots = useAppStore.getState().bots
    const botId = bots[0]!.bot_id
    const entries = [
      makeUserEntry(sid, 1, '你好'),
      makeAssistantEntry(
        sid,
        2,
        'turn-1',
        botId,
        '你好！已进入规划模式（`/plan`）。\n\n请告诉我你想要规划的具体任务、功能或问题，我会先和你确认需求与目标，再为你制定详细的实施方案。',
      ),
      makeUserEntry(sid, 3, '你能干什么?'),
    ]
    const liveTurn = makeLiveTurn(botId, { turn_id: 'turn-2', text: '' })

    const el = await mountNode(
      <div data-slot="chat-scroll-region" className="min-h-0 flex-1 overflow-y-auto" style={{ height: '600px', overflowAnchor: 'none' }}>
        <ChatMessageList
          entries={entries}
          liveTurn={liveTurn}
          sessionId={sid}
          isGroupChat={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>,
    )

    const user1 = el.querySelector<HTMLElement>('[data-entry-seq="1"]')!
    const assistant1 = el.querySelector<HTMLElement>('[data-entry-seq="2"]')!
    const assistantActionBar = assistant1.querySelector<HTMLElement>('[data-slot="message-actions"]')!
    const user2 = el.querySelector<HTMLElement>('[data-entry-seq="3"]')!
    const liveRow = el.querySelector<HTMLElement>('[data-slot="live-turn"]')!

    expect(assistant1.contains(assistantActionBar)).toBe(true)
    expect(isStrictlyBefore(user1, assistant1)).toBe(true)
    expect(isStrictlyBefore(assistantActionBar, user2)).toBe(true)
    expect(isStrictlyBefore(assistant1, user2)).toBe(true)
    expect(isStrictlyBefore(user2, liveRow)).toBe(true)

    // No message row relies on collapsing external mt-6 / mt-1.5 margins
    for (const node of [user1, assistant1, user2, liveRow]) {
      expect(node.className).not.toMatch(/\bmt-(?:6|1\.5)\b/)
      expect(node.className).toContain('w-full')
    }
  })
})

describe('D67-3: Tall multiline assistant bubble + StructuredErrorCard vertical partitioning (Screenshot #4)', () => {
  it('places StructuredErrorCard strictly after a tall multiline assistant bubble in ChatView with min-h-0 scroll isolation', async () => {
    const sid = await setupDemoStore('zh-CN')
    const bots = useAppStore.getState().bots
    const botId = bots[0]!.bot_id
    const baseSnap = useAppStore.getState().snapshots[sid]!

    const tallAssistantText = [
      '已为你整理好实施方案：`implementation_plan.md`（也可以使用 `/artifact` 查看）。',
      '',
      '请在回复中确认是否按此方案执行，并顺便告诉我两点偏好：',
      '- **输出方式**：直接在这里输出完整可复制的 HTML 代码，还是同时写入文件？',
      '- **交互控制条**：需要保留底部的暂停/调速/互动按钮，还是更想要纯净无 UI 的动画画面？',
    ].join('\n')

    const entries: TimelineEntry[] = [
      makeUserEntry(sid, 1, '请帮我写一个实施方案'),
      makeAssistantEntry(sid, 2, 'turn-plan-1', botId, tallAssistantText),
    ]
    const nextSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 2,
      entries,
      summary: { ...baseSnap.summary, is_running: false },
    }

    await act(async () => {
      useAppStore.setState((s) => ({
        activeSessionId: sid,
        snapshots: { ...s.snapshots, [sid]: nextSnap },
        sessionErrors: {
          ...s.sessionErrors,
          [sid]: {
            session_id: sid,
            error: {
              code: 'validation_failed',
              message: 'Upstream request rejected while sending quoted reply.',
              details: '400 Bad Request',
              retryable: true,
              recovery_action: { kind: 'retry' },
            },
          },
        },
      }))
    })

    const el = await mountNode(<ChatView />)
    const scrollRegion = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
    const list = el.querySelector<HTMLElement>('[data-slot="chat-message-list"]')!
    const tallAssistant = el.querySelector<HTMLElement>('[data-entry-seq="2"][data-entry-kind="assistant_message"]')!
    const assistantActions = tallAssistant.querySelector<HTMLElement>('[data-slot="message-actions"]')!
    const errorCard = el.querySelector<HTMLElement>('[data-slot="session-inline-error"]')!
    const composer = el.querySelector<HTMLElement>('[data-composer-input]')!

    expect(scrollRegion.className).toContain('min-h-0')
    expect(scrollRegion.className).toContain('flex-1')
    expect(scrollRegion.className).toContain('overflow-y-auto')
    expect(scrollRegion.style.overflowAnchor).toBe('none')

    expect(list.getAttribute('data-virtualized')).toBe('false')
    expect(list.querySelector('[data-virtuoso-scroller]')).toBeNull()
    expect(scrollRegion.contains(tallAssistant)).toBe(true)
    expect(scrollRegion.contains(errorCard)).toBe(true)
    expect(scrollRegion.contains(composer)).toBe(false)

    expect(isStrictlyBefore(tallAssistant, errorCard)).toBe(true)
    expect(isStrictlyBefore(assistantActions, errorCard)).toBe(true)
    expect(isStrictlyBefore(list, errorCard)).toBe(true)
    expect(isStrictlyBefore(errorCard, composer)).toBe(true)
  })
})

describe('D67-4: Long virtualized session (> CHAT_VIRTUALIZE_THRESHOLD) stable Footer LiveTurn', () => {
  it('renders > 150 entries via Virtuoso with flow-root padding rows and updates streaming LiveTurn in place without remounting', async () => {
    const sid = await setupDemoStore('en')
    const bots = useAppStore.getState().bots
    const botId = bots[0]!.bot_id
    const totalCount = CHAT_VIRTUALIZE_THRESHOLD + 20
    const entries: TimelineEntry[] = Array.from({ length: totalCount }, (_, i) =>
      i % 2 === 0
        ? makeUserEntry(sid, i + 1, `User turn ${i + 1}`)
        : makeAssistantEntry(sid, i + 1, `turn-${i + 1}`, botId, `Assistant reply ${i + 1}`),
    )

    const renderList = (liveText: string) => (
      <div data-slot="chat-scroll-region" className="min-h-0 flex-1 overflow-y-auto" style={{ height: '600px', overflowAnchor: 'none' }}>
        <ChatMessageList
          entries={entries}
          liveTurn={makeLiveTurn(botId, { turn_id: 'turn-virt-live', text: liveText })}
          sessionId={sid}
          isGroupChat={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>
    )

    const el = await mountNode(renderList('Chunk 1'))
    await flushMicrotasks()

    const list = el.querySelector<HTMLElement>('[data-slot="chat-message-list"]')!
    expect(list.getAttribute('data-virtualized')).toBe('true')
    expect(list.getAttribute('data-total-items')).toBe(String(totalCount))

    const mountedEntries = Array.from(list.querySelectorAll<HTMLElement>('[data-entry-seq]'))
    expect(mountedEntries.length).toBeGreaterThan(0)
    expect(mountedEntries.length).toBeLessThan(100)

    const liveNodeBefore = list.querySelector<HTMLElement>('[data-slot="live-turn"]')!
    expect(liveNodeBefore).not.toBeNull()
    expect(liveNodeBefore.textContent).toContain('Chunk 1')

    // LiveTurn sits strictly after the last mounted virtualized entry inside Virtuoso's Footer
    const lastMountedEntry = mountedEntries[mountedEntries.length - 1]!
    expect(isStrictlyBefore(lastMountedEntry, liveNodeBefore)).toBe(true)

    // Verify padding-based flow-root wrappers (zero margin-top collapse on virtualized items)
    for (const item of mountedEntries) {
      expect(item.className).not.toMatch(/\bmt-(?:6|1\.5)\b/)
      expect(item.parentElement?.className).toContain('flow-root')
    }

    // Stream 5 text_delta updates -> exact same LiveTurn DOM element instance (zero unmount/remount)
    for (let step = 2; step <= 6; step += 1) {
      await act(async () => {
        root!.render(<TooltipProvider delayDuration={0}>{renderList(`Chunk 1 .. Chunk ${step}`)}</TooltipProvider>)
      })
      const liveNodeAfter = list.querySelector<HTMLElement>('[data-slot="live-turn"]')!
      expect(liveNodeAfter).toBe(liveNodeBefore)
      expect(liveNodeAfter.textContent).toContain(`Chunk ${step}`)
    }
  })
})

describe('D67-5 & D67-6: Zero-jitter monotonic stick-to-bottom, SplitChatPane, and D65 handoff', () => {
  it('scrolls monotonically without smooth-scroll bounce while pinned, yields cleanly on user scroll-up, and sets overflow-anchor: none on SplitChatPane', async () => {
    const sid = await setupDemoStore('en')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const baseSnap = useAppStore.getState().snapshots[sid]!
    const seededSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 1,
      entries: [makeUserEntry(sid, 1, 'Stream something long')],
      summary: { ...baseSnap.summary, is_running: true },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        activeSessionId: sid,
        snapshots: { ...s.snapshots, [sid]: seededSnap },
      }))
    })

    const el = await mountNode(<ChatView />)
    const scroller = el.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!
    expect(scroller.style.overflowAnchor).toBe('none')

    let currentScrollHeight = 600
    Object.defineProperty(scroller, 'scrollHeight', {
      get: () => currentScrollHeight,
      configurable: true,
    })
    Object.defineProperty(scroller, 'clientHeight', { value: 400, configurable: true })
    scroller.scrollTop = 200

    const smoothCalls: ScrollToOptions[] = []
    const origScrollTo = scroller.scrollTo?.bind(scroller)
    scroller.scrollTo = vi.fn((arg?: ScrollToOptions | number) => {
      if (typeof arg === 'object' && arg?.behavior === 'smooth') {
        smoothCalls.push(arg)
      }
      if (origScrollTo && typeof arg === 'object') {
        origScrollTo(arg)
      }
    }) as typeof scroller.scrollTo

    // Start streaming and grow scrollHeight monotonically across 6 deltas while pinned to bottom
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: 'turn-scroll-d67',
        bot_id: botId,
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        seq: 1,
        timestamp_ms: Date.now(),
      })
    })

    let prevScrollTop = scroller.scrollTop
    for (let i = 1; i <= 6; i += 1) {
      currentScrollHeight = 600 + i * 80
      await act(async () => {
        useAppStore.getState().applyStreamDelta({
          kind: 'text_delta',
          session_id: sid,
          turn_id: 'turn-scroll-d67',
          bot_id: botId,
          attempt_epoch: 1,
          seq: i + 1,
          delta: `Delta line ${i}\n\n`,
        })
      })
      expect(scroller.scrollTop).toBeGreaterThanOrEqual(prevScrollTop)
      prevScrollTop = scroller.scrollTop
    }
    expect(smoothCalls).toEqual([])

    // User scrolls up >48px away from bottom -> auto-pin disengages and NEVER fights back
    scroller.scrollTop = 120
    await act(async () => {
      scroller.dispatchEvent(new Event('scroll'))
    })
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()

    currentScrollHeight += 120
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'text_delta',
        session_id: sid,
        turn_id: 'turn-scroll-d67',
        bot_id: botId,
        attempt_epoch: 1,
        seq: 8,
        delta: 'More streaming text while user inspects history',
      })
    })
    expect(scroller.scrollTop).toBe(120)

    // D65 handoff compatibility: persisted assistant_message with same turn_id deduplicates liveTurn to 1 bubble
    const persistedSnap: CanonicalSessionSnapshot = {
      ...seededSnap,
      head_seq: 2,
      entries: [
        ...seededSnap.entries,
        makeAssistantEntry(sid, 2, 'turn-scroll-d67', botId, 'Final persisted text'),
      ],
      summary: { ...seededSnap.summary, is_running: false },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: { ...s.snapshots, [sid]: persistedSnap },
      }))
    })
    expect(el.querySelectorAll('[data-entry-kind="assistant_message"]').length).toBe(1)
    expect(el.querySelectorAll('[data-slot="live-turn"]').length).toBe(0)

    // Verify SplitChatPane also applies overflow-anchor: none and normal-flow structure
    const splitEl = await mountNode(
      <SplitChatPane
        paneIndex={1}
        sessionId={sid}
        focused={false}
        onFocus={() => {}}
        onSelectSession={() => {}}
        onPromotePrimary={() => {}}
        onClose={() => {}}
      />,
    )
    const splitScroll = splitEl.querySelector<HTMLElement>('[data-slot="split-chat-scroll-region"]')!
    expect(splitScroll).not.toBeNull()
    expect(splitScroll.style.overflowAnchor).toBe('none')
    expect(splitScroll.className).toContain('min-h-0')
    expect(splitScroll.className).toContain('flex-1')
    expect(splitScroll.className).toContain('overflow-y-auto')
  })

  it('P3: detaches immediately on gentle upward wheel inside the 48px band without rubber-banding, and re-attaches when scrolling back down to bottom', async () => {
    const sid = await setupDemoStore('en')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const baseSnap = useAppStore.getState().snapshots[sid]!
    const seededSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 1,
      entries: [makeUserEntry(sid, 1, 'Verify gentle upward wheel inside 48px band')],
      summary: { ...baseSnap.summary, is_running: true },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        activeSessionId: sid,
        snapshots: { ...s.snapshots, [sid]: seededSnap },
      }))
    })

    const el = await mountNode(<ChatView />)
    const scroller = el.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!

    let currentScrollHeight = 1000
    Object.defineProperty(scroller, 'scrollHeight', {
      get: () => currentScrollHeight,
      configurable: true,
    })
    Object.defineProperty(scroller, 'clientHeight', { value: 400, configurable: true })
    // Exact bottom: maxScrollTop = 1000 - 400 = 600
    scroller.scrollTop = 600

    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: 'turn-p3-wheel',
        bot_id: botId,
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        seq: 1,
        timestamp_ms: Date.now(),
      })
    })
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()

    // (a) Gentle upward wheel (deltaY = -12) leaves scrollTop only 12px (< 48px threshold) from bottom
    await act(async () => {
      scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: -12, bubbles: true }))
      scroller.scrollTop = 588
      scroller.dispatchEvent(new Event('scroll'))
    })
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()

    // Subsequent text_delta updates + scrollHeight growth must NOT rubber-band scrollTop back to bottom
    for (let i = 1; i <= 3; i += 1) {
      currentScrollHeight = 1000 + i * 60
      await act(async () => {
        useAppStore.getState().applyStreamDelta({
          kind: 'text_delta',
          session_id: sid,
          turn_id: 'turn-p3-wheel',
          bot_id: botId,
          attempt_epoch: 1,
          seq: i + 1,
          delta: `Streaming chunk ${i}\n\n`,
        })
      })
      expect(scroller.scrollTop).toBe(588)
      expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()
    }

    // (b) Scrolling downward back to bottom re-attaches auto-pin
    const maxAtBottom = currentScrollHeight - 400
    await act(async () => {
      scroller.scrollTop = maxAtBottom - 10
      scroller.dispatchEvent(new Event('scroll'))
    })
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()

    // Once re-attached, new text_delta updates resume monotonic bottom-following
    currentScrollHeight += 80
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'text_delta',
        session_id: sid,
        turn_id: 'turn-p3-wheel',
        bot_id: botId,
        attempt_epoch: 1,
        seq: 5,
        delta: 'Re-attached streaming chunk\n\n',
      })
    })
    expect(scroller.scrollTop).toBe(currentScrollHeight)
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
  })

  it('B1(a): does not falsely re-attach on 1px upward trackpad micro-scroll at exact bottom (distance <= 2), and re-attaches on downward scroll back to bottom', async () => {
    const sid = await setupDemoStore('en')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const baseSnap = useAppStore.getState().snapshots[sid]!
    const seededSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 1,
      entries: [makeUserEntry(sid, 1, 'Verify 1px upward trackpad micro-scroll')],
      summary: { ...baseSnap.summary, is_running: true },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        activeSessionId: sid,
        snapshots: { ...s.snapshots, [sid]: seededSnap },
      }))
    })

    const el = await mountNode(<ChatView />)
    const scroller = el.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!

    let currentScrollHeight = 1000
    Object.defineProperty(scroller, 'scrollHeight', {
      get: () => currentScrollHeight,
      configurable: true,
    })
    Object.defineProperty(scroller, 'clientHeight', { value: 400, configurable: true })
    scroller.scrollTop = 600 // distance = 0

    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: 'turn-b1a-micro',
        bot_id: botId,
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        seq: 1,
        timestamp_ms: Date.now(),
      })
    })
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()

    // 1px upward micro-scroll leaves distance = 1 (<= 2); directional guard MUST keep detached
    await act(async () => {
      scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: -1, bubbles: true }))
      scroller.scrollTop = 599
      scroller.dispatchEvent(new Event('scroll'))
    })
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()

    // 3 subsequent streaming deltas with growing scrollHeight must NOT snap scrollTop back down
    for (let i = 1; i <= 3; i += 1) {
      currentScrollHeight = 1000 + i * 50
      await act(async () => {
        useAppStore.getState().applyStreamDelta({
          kind: 'text_delta',
          session_id: sid,
          turn_id: 'turn-b1a-micro',
          bot_id: botId,
          attempt_epoch: 1,
          seq: i + 1,
          delta: `Micro-scroll delta ${i}\n\n`,
        })
      })
      expect(scroller.scrollTop).toBe(599)
      expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()
    }

    // Scrolling downward back to exact bottom cleanly re-attaches and hides the pill
    const maxAtBottom = currentScrollHeight - 400
    await act(async () => {
      scroller.scrollTop = maxAtBottom
      scroller.dispatchEvent(new Event('scroll'))
    })
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
  })

  it('B1(b): resets detached scroll state, userScrolledUpRef, and hasNewContent when switching activeSessionId', async () => {
    const sidA = await setupDemoStore('en')
    const botId = useAppStore.getState().bots[0]!.bot_id
    const allSessions = useAppStore.getState().sessions
    const sidB = allSessions.find((s) => s.session_id !== sidA)?.session_id ?? 'sess-b1b-second'

    const baseSnapA = useAppStore.getState().snapshots[sidA]!
    const snapA: CanonicalSessionSnapshot = {
      ...baseSnapA,
      head_seq: 2,
      entries: [
        makeUserEntry(sidA, 1, 'Session A prompt'),
        makeAssistantEntry(sidA, 2, 'turn-a-1', botId, 'Session A reply'),
      ],
      summary: { ...baseSnapA.summary, is_running: false },
    }
    const snapB: CanonicalSessionSnapshot = {
      ...baseSnapA,
      head_seq: 2,
      entries: [
        makeUserEntry(sidB, 1, 'Session B prompt'),
        makeAssistantEntry(sidB, 2, 'turn-b-1', botId, 'Session B reply'),
      ],
      summary: { ...baseSnapA.summary, session_id: sidB, title: 'Session B', is_running: false },
    }

    await act(async () => {
      useAppStore.setState((s) => ({
        activeSessionId: sidA,
        snapshots: { ...s.snapshots, [sidA]: snapA, [sidB]: snapB },
      }))
    })

    const el = await mountNode(<ChatView />)
    const scroller = el.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!
    let currentScrollHeight = 1200
    Object.defineProperty(scroller, 'scrollHeight', {
      get: () => currentScrollHeight,
      configurable: true,
    })
    Object.defineProperty(scroller, 'clientHeight', { value: 400, configurable: true })
    scroller.scrollTop = 800

    // Detach in Session A via upward wheel + scroll up, then push a new entry to raise hasNewContent
    await act(async () => {
      scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: -20, bubbles: true }))
      scroller.scrollTop = 200
      scroller.dispatchEvent(new Event('scroll'))
    })
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          [sidA]: {
            ...snapA,
            head_seq: 3,
            entries: [...snapA.entries, makeUserEntry(sidA, 3, 'New message while scrolled up')],
          },
        },
      }))
    })
    const pillA = el.querySelector<HTMLButtonElement>('[data-slot="scroll-to-bottom-pill"]')!
    expect(pillA).not.toBeNull()
    expect(pillA.getAttribute('data-has-new-content')).toBe('true')

    // Switch activeSessionId to Session B -> resets to bottom with NO residual pill and NO residual hasNewContent
    currentScrollHeight = 900
    await act(async () => {
      useAppStore.setState({ activeSessionId: sidB })
    })
    expect(scroller.scrollTop).toBe(900)
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
  })

  it('N1: detaches standalone ChatMessageList on 2px upward wheel without immediate re-lock on scroll', async () => {
    const sid = await setupDemoStore('en')
    const bots = useAppStore.getState().bots
    const entries = Array.from({ length: 12 }, (_, i) => makeUserEntry(sid, i + 1, `Standalone row ${i + 1}`))

    const el = await mountNode(
      <div data-slot="split-scroll-host" className="overflow-y-auto" style={{ height: '400px' }}>
        <ChatMessageList
          entries={entries}
          sessionId={sid}
          isGroupChat={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>,
    )
    await flushMicrotasks()

    const scrollHost = el.querySelector<HTMLElement>('[data-slot="split-scroll-host"]')!
    Object.defineProperty(scrollHost, 'scrollHeight', { value: 1000, configurable: true })
    Object.defineProperty(scrollHost, 'clientHeight', { value: 400, configurable: true })
    scrollHost.scrollTop = 600

    await act(async () => {
      scrollHost.dispatchEvent(new WheelEvent('wheel', { deltaY: -2, bubbles: true }))
      scrollHost.scrollTop = 598
      scrollHost.dispatchEvent(new Event('scroll'))
    })
    expect(el.querySelector('[data-slot="chat-jump-to-bottom"]')).not.toBeNull()
  })
})
