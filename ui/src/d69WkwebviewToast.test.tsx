// D69-UI-WKWEBVIEW-TOAST-FIX Regression Suite
// Covers:
// 1. Static CSS & ChatMessageItem markup invariants (zero opacity:0 in 6 entrance keyframes,
//    zero blur() in stream-in, zero hx-enter-subtle on persisted user/assistant messages)
// 2. probeAllBackends same-source replaceKey replacement (1 store toast + 1 DOM toast with latest text)
// 3. Wall-clock hard TTL under occluded/hidden document (<= 8000ms auto-removal + zero leaked timers)
// 4. Manual × dismiss button ([data-toast-close], localized aria-label, immediate store + DOM removal, F6 focus)
// 5. Plan B1 top-right placement + dynamic CuaStatusCapsule avoidance (56px <-> >=108px <-> 56px)
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type {
  AgentBackendStatus,
  CommandResponse,
  CuaRunSnapshot,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { ToastHost } from '@/components/ToastHost'
import {
  TOAST_CUA_TOP_OFFSET,
  TOAST_RIGHT_OFFSET,
  TOAST_TOP_OFFSET,
} from '@/components/ui/sonner'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport } from '@/transport/demoTransport'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let hiddenSpy: ReturnType<typeof vi.spyOn> | null = null

async function flushSonnerDismiss() {
  // Sonner schedules 2 chained rAFs (Observer.dismiss -> Toaster subscriber)
  // before committing delete=true, then a 200ms TIME_BEFORE_UNMOUNT timeout.
  await act(async () => {
    vi.advanceTimersByTime(50)
  })
  await act(async () => {
    vi.advanceTimersByTime(250)
  })
}

async function mountNode(node: ReactNode) {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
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

function extractKeyframesBlock(css: string, name: string): string {
  const re = new RegExp(`@keyframes\\s+${name}\\s*\\{`)
  const match = re.exec(css)
  if (!match) {
    throw new Error(`Missing @keyframes ${name} in ui/src/index.css`)
  }
  let depth = 0
  let started = false
  for (let i = match.index; i < css.length; i += 1) {
    const ch = css[i]
    if (ch === '{') {
      depth += 1
      started = true
    } else if (ch === '}') {
      depth -= 1
      if (started && depth === 0) {
        return css.slice(match.index, i + 1)
      }
    }
  }
  throw new Error(`Unterminated @keyframes ${name} in ui/src/index.css`)
}

function makeBackend(
  base: AgentBackendStatus,
  id: string,
  primary: 'ready' | 'unauthenticated',
): AgentBackendStatus {
  return {
    ...base,
    backend_id: id,
    display_name: id,
    ui_status: {
      ...base.ui_status,
      primary,
    },
  }
}

function makeActiveCuaSnapshot(): CuaRunSnapshot {
  return {
    run_id: 'cua-run-d69',
    session_id: 'sess-d69',
    state: 'running_background',
    target: { kind: 'builtin_browser', url: 'https://example.com' },
    status_summary: 'Checking build status',
    updated_at_ms: 1765700000000,
    started_at_ms: 1765699990000,
    last_action: null,
  } as unknown as CuaRunSnapshot
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  useAppStore.setState({
    toasts: [],
    sidecarOpen: false,
    cuaSnapshot: null,
    cuaError: null,
    lastCuaStopAck: null,
  })
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
  if (hiddenSpy) {
    hiddenSpy.mockRestore()
    hiddenSpy = null
  }
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    sidecarOpen: false,
    cuaSnapshot: null,
    cuaError: null,
    lastCuaStopAck: null,
  })
  vi.useRealTimers()
})

describe('D69-UI-WKWEBVIEW-TOAST-FIX regression suite', () => {
  it('1. removes opacity:0 from all 6 entrance @keyframes, removes blur() from stream-in, and drops hx-enter-subtle from persisted user/assistant messages', async () => {
    const modName = ['node', 'fs'].join(':')
    const fsMod = (await import(/* @vite-ignore */ modName)) as {
      readFileSync: (p: string, enc: string) => string
    }
    const css = fsMod.readFileSync('src/index.css', 'utf8')
    const keyframeNames = [
      'hx-enter-subtle',
      'hx-jumpin',
      'hx-reveal',
      'stream-in',
      'fade-up',
      'pop-in',
    ] as const

    for (const name of keyframeNames) {
      const block = extractKeyframesBlock(css, name)
      expect(block, `@keyframes ${name} must not freeze at opacity: 0`).not.toMatch(/opacity\s*:\s*0(?:\b|;|\s)/)
    }
    const streamInBlock = extractKeyframesBlock(css, 'stream-in')
    expect(streamInBlock).not.toContain('blur(')

    // P1: Active top Sonner toast wrapper must override enter transition freeze under WKWebView occlusion.
    const sonnerTopRuleMatch = css.match(
      /\[data-sonner-toast\]\[data-y-position='top'\]:not\(\[data-removed='true'\]\):not\(\[data-visible='false'\]\):not\(\[data-swiping='true'\]\)\s*\{([^}]*)\}/,
    )
    expect(sonnerTopRuleMatch, 'Missing active top [data-sonner-toast] occlusion guard rule').not.toBeNull()
    expect(sonnerTopRuleMatch![1]).toMatch(/opacity\s*:\s*1\b/)
    expect(sonnerTopRuleMatch![1]).toMatch(/transition\s*:\s*none\b/)

    const userEntry: TimelineEntry = {
      session_id: 'sess-d69',
      seq: 1,
      timestamp_ms: 1765700000000,
      kind: {
        kind: 'user_message',
        text: 'Persisted user message',
        mentions: [],
        attachments: [],
        reply_to: null,
      },
    }
    const assistantEntry: TimelineEntry = {
      session_id: 'sess-d69',
      seq: 2,
      timestamp_ms: 1765700060000,
      kind: {
        kind: 'assistant_message',
        turn_id: 'turn-d69',
        bot_id: 'bot-1',
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        attempt_epoch: 1,
        text: 'Persisted assistant message',
        reasoning_summary: null,
        tool_receipts: [],
        routing_rationale: null,
      },
    }

    const container = await mountNode(
      <>
        <ChatMessageItem
          entry={userEntry}
          sessionId="sess-d69"
          isGroupChat={false}
          isGroupedContinuation={false}
          spacingClass="pt-4"
          spacingKind="first"
          retryPrompt={null}
          liveTurnActive={false}
          switched={false}
          bots={[]}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
        <ChatMessageItem
          entry={assistantEntry}
          sessionId="sess-d69"
          isGroupChat={false}
          isGroupedContinuation={false}
          spacingClass="pt-4"
          spacingKind="cross"
          retryPrompt={null}
          liveTurnActive={false}
          switched={false}
          bots={[]}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </>,
    )

    const userEl = container.querySelector<HTMLElement>('[data-entry-kind="user_message"]')
    const assistantEl = container.querySelector<HTMLElement>('[data-entry-kind="assistant_message"]')
    expect(userEl).not.toBeNull()
    expect(assistantEl).not.toBeNull()
    expect(userEl?.classList.contains('hx-enter-subtle')).toBe(false)
    expect(assistantEl?.classList.contains('hx-enter-subtle')).toBe(false)
  })

  it('2. probeAllBackends replaces previous probe toast in store and DOM with strictly 1 toast carrying only the latest text', async () => {
    vi.useFakeTimers()
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
    const baseBackend = useAppStore.getState().backends[0]!
    let probeCall = 0
    const origCommand = demo.command.bind(demo)
    demo.command = async (cmd) => {
      if (cmd.op === 'probe_all_backends') {
        probeCall += 1
        const backends =
          probeCall === 1
            ? [
                makeBackend(baseBackend, 'engine-a', 'ready'),
                makeBackend(baseBackend, 'engine-b', 'unauthenticated'),
              ]
            : [
                makeBackend(baseBackend, 'engine-a', 'ready'),
                makeBackend(baseBackend, 'engine-b', 'ready'),
                makeBackend(baseBackend, 'engine-c', 'ready'),
              ]
        return { op: 'backends_probed', backends } as CommandResponse
      }
      return origCommand(cmd)
    }

    await mountNode(<ToastHost />)

    await act(async () => {
      await useAppStore.getState().probeAllBackends({ notify: true })
    })
    await act(async () => {
      vi.advanceTimersByTime(20)
    })

    const firstExpected = i18n.t('engines.probeCompleteToast', { ready: 1, needsAuth: 1 })
    expect(useAppStore.getState().toasts).toHaveLength(1)
    expect(useAppStore.getState().toasts[0]?.replaceKey).toBe('engines:probe-complete')
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(1)
    expect(document.querySelector('[data-slot="toast"]')?.textContent).toContain(firstExpected)

    await act(async () => {
      await useAppStore.getState().probeAllBackends({ notify: true })
    })
    await flushSonnerDismiss()

    const secondExpected = i18n.t('engines.probeCompleteToast', { ready: 3, needsAuth: 0 })
    expect(useAppStore.getState().toasts).toHaveLength(1)
    expect(useAppStore.getState().toasts[0]?.text).toBe(secondExpected)
    const renderedToasts = document.querySelectorAll('[data-slot="toast"]')
    expect(renderedToasts).toHaveLength(1)
    expect(renderedToasts[0]?.textContent).toContain(secondExpected)
    expect(renderedToasts[0]?.textContent).not.toContain(firstExpected)
  })

  it('3. hard wall-clock TTL cleans up toasts under document.hidden === true (<= 8000ms) and clears timers on dismiss/replace/dispose', async () => {
    vi.useFakeTimers()
    hiddenSpy = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true)
    document.dispatchEvent(new Event('visibilitychange'))

    await mountNode(<ToastHost />)

    await act(async () => {
      useAppStore.getState().pushToast({ tone: 'ok', text: 'Default occluded toast' })
    })
    await act(async () => {
      vi.advanceTimersByTime(20)
    })
    expect(useAppStore.getState().toasts).toHaveLength(1)
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(1)

    // Still visible after normal 3.5s duration because Sonner pauses while document.hidden === true.
    await act(async () => {
      vi.advanceTimersByTime(4000)
    })
    expect(useAppStore.getState().toasts).toHaveLength(1)

    // Hard wall-clock TTL (6500ms for default 3.5s toast) forces dismissal <= 8000ms.
    await act(async () => {
      vi.advanceTimersByTime(2500)
    })
    expect(useAppStore.getState().toasts).toHaveLength(0)
    await flushSonnerDismiss()
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(0)

    // 5s undo toast also expires within <= 8000ms hard cap.
    await act(async () => {
      useAppStore.getState().pushToast({
        tone: 'info',
        icon: 'undo',
        text: 'Undo occluded toast',
        durationMs: 5000,
      })
    })
    await act(async () => {
      vi.advanceTimersByTime(8000)
    })
    expect(useAppStore.getState().toasts).toHaveLength(0)
    await flushSonnerDismiss()
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(0)

    // Verify zero leaked timers after dismissToast, replaceKey replacement, and disposeTransport.
    await act(async () => {
      const id1 = useAppStore.getState().pushToast({
        tone: 'info',
        text: 'Replace me 1',
        replaceKey: 'k-clean',
      })
      useAppStore.getState().pushToast({
        tone: 'info',
        text: 'Replace me 2',
        replaceKey: 'k-clean',
      })
      const idManual = useAppStore.getState().pushToast({ tone: 'ok', text: 'Manual clear' })
      useAppStore.getState().dismissToast(idManual)
      expect(id1).toBeGreaterThan(0)
    })
    await flushSonnerDismiss()
    expect(useAppStore.getState().toasts).toHaveLength(1)

    await act(async () => {
      await useAppStore.getState().disposeTransport()
      useAppStore.setState({ toasts: [] })
    })
    await flushSonnerDismiss()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('4. manual × button dismisses toast immediately from store and DOM, has localized aria-label, and is reachable via F6', async () => {
    vi.useFakeTimers()
    await mountNode(<ToastHost />)

    await act(async () => {
      useAppStore.getState().pushToast({ tone: 'info', text: 'Dismissible toast' })
    })
    await act(async () => {
      vi.advanceTimersByTime(20)
    })

    const closeBtn = document.querySelector<HTMLButtonElement>('[data-toast-close]')
    expect(closeBtn).not.toBeNull()
    expect(closeBtn?.getAttribute('aria-label')).toBe(i18n.t('common.close'))

    // F6 focuses the close button when no action button is present.
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'F6', bubbles: true }))
    })
    expect(document.activeElement).toBe(closeBtn)

    await act(async () => {
      closeBtn!.click()
    })
    expect(useAppStore.getState().toasts).toHaveLength(0)

    await flushSonnerDismiss()
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(0)

    // P2: Clicking [data-toast-action] (e.g. Undo) also clears the toast from store and cancels its hard timer.
    const actionRun = vi.fn()
    await act(async () => {
      useAppStore.getState().pushToast({
        tone: 'info',
        icon: 'undo',
        text: 'Undoable toast',
        durationMs: 5000,
        action: { label: 'Undo', run: actionRun },
      })
    })
    await act(async () => {
      vi.advanceTimersByTime(20)
    })
    const actionBtn = document.querySelector<HTMLButtonElement>('[data-toast-action]')
    expect(actionBtn).not.toBeNull()
    await act(async () => {
      actionBtn!.click()
    })
    expect(actionRun).toHaveBeenCalledTimes(1)
    expect(useAppStore.getState().toasts).toHaveLength(0)
    await flushSonnerDismiss()
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(0)
    expect(vi.getTimerCount()).toBe(0)
  })

  it('5. uses Plan B1 top-right placement (56px/16px) and dynamically shifts below CuaStatusCapsule (>= 108px) then restores on hide or sidecar open', async () => {
    vi.useFakeTimers()
    await mountNode(
      <>
        <div data-slot="cua-capsule" />
        <ToastHost />
      </>,
    )
    await act(async () => {
      useAppStore.getState().pushToast({ tone: 'ok', text: 'Position probe toast' })
    })
    await act(async () => {
      vi.advanceTimersByTime(20)
    })

    const toaster = document.querySelector<HTMLOListElement>('ol[data-sonner-toaster]')
    expect(toaster).not.toBeNull()
    expect(toaster?.getAttribute('data-y-position')).toBe('top')
    expect(toaster?.getAttribute('data-x-position')).toBe('right')
    expect(toaster?.style.getPropertyValue('--offset-top')).toBe(`${TOAST_TOP_OFFSET}px`)
    expect(toaster?.style.getPropertyValue('--offset-right')).toBe(`${TOAST_RIGHT_OFFSET}px`)
    expect(toaster?.style.getPropertyValue('--mobile-offset-top')).toBe(`${TOAST_TOP_OFFSET}px`)
    expect(toaster?.style.getPropertyValue('--mobile-offset-right')).toBe(`${TOAST_RIGHT_OFFSET}px`)

    // Active CUA capsule with jsdom bottom=0 falls back safely to TOAST_CUA_TOP_OFFSET (108px).
    await act(async () => {
      useAppStore.setState({ cuaSnapshot: makeActiveCuaSnapshot(), sidecarOpen: false })
    })
    expect(toaster?.style.getPropertyValue('--offset-top')).toBe(`${TOAST_CUA_TOP_OFFSET}px`)
    expect(toaster?.style.getPropertyValue('--mobile-offset-top')).toBe(`${TOAST_CUA_TOP_OFFSET}px`)

    // When capsule renders taller (bottom = 132px), offset shifts to Math.ceil(132 + 8) = 140px.
    const capsuleEl = document.querySelector<HTMLElement>('[data-slot="cua-capsule"]')!
    const rectSpy = vi.spyOn(capsuleEl, 'getBoundingClientRect').mockReturnValue({
      top: 48,
      bottom: 132,
      left: 600,
      right: 980,
      width: 380,
      height: 84,
      x: 600,
      y: 48,
      toJSON: () => ({}),
    })
    await act(async () => {
      useAppStore.setState({
        cuaSnapshot: { ...makeActiveCuaSnapshot(), status_summary: 'Expanded status text' },
      })
    })
    expect(toaster?.style.getPropertyValue('--offset-top')).toBe('140px')
    expect(toaster?.style.getPropertyValue('--mobile-offset-top')).toBe('140px')
    rectSpy.mockRestore()

    // Opening sidecar hides floating CuaStatusCapsule -> returns to 56px.
    await act(async () => {
      useAppStore.setState({ sidecarOpen: true })
    })
    expect(toaster?.style.getPropertyValue('--offset-top')).toBe(`${TOAST_TOP_OFFSET}px`)

    // Closing sidecar restores CUA avoidance (>= 108px); clearing CUA restores 56px.
    await act(async () => {
      useAppStore.setState({ sidecarOpen: false })
    })
    expect(toaster?.style.getPropertyValue('--offset-top')).toBe(`${TOAST_CUA_TOP_OFFSET}px`)

    await act(async () => {
      useAppStore.setState({ cuaSnapshot: null })
    })
    expect(toaster?.style.getPropertyValue('--offset-top')).toBe(`${TOAST_TOP_OFFSET}px`)
  })
})
