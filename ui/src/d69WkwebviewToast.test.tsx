// D69 + D70 Pure React + Zustand ToastHost & Unified Engine Count Regression Suite
// Covers:
// 1. Static CSS, ToastHost/sonner zero-Sonner runtime, and ChatMessageItem markup invariants
// 2. summarizeEngineReadiness KPI parity (5/8 ready, 3 need action) + probing > 0 -> trailing
//    backend_updated in-place refresh to final probeCompleteToast (replaceKey: 'engines:probe-complete')
// 3. Never-firing NO-OP requestAnimationFrame + document.hidden === true: wall-clock TTL & manual ×
//    dismiss synchronously unmount [data-slot="toast"] from DOM with zero rAF dependency and zero timer leaks
// 4. Hover pause pauses ONLY normal timer when !document.hidden (never blocks hard TTL), onAction cleanup, F6 focus
// 5. top-center main-stage centering (sidebar expanded/collapsed/absent) + dynamic CuaStatusCapsule
//    horizontal-intersection avoidance (overlapping, non-overlapping, jsdom fallback, sidecar toggle)
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type {
  AgentBackendStatus,
  CommandResponse,
  CuaRunSnapshot,
  StreamPayload,
  StreamTopic,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { summarizeEngineReadiness } from '@/components/engines/enginesHelpers'
import { EnginesToolbarAndUpdates } from '@/components/views/EnginesToolbarAndUpdates'
import { ToastHost } from '@/components/ToastHost'
import {
  TOAST_CUA_TOP_OFFSET,
  TOAST_DURATION_MS,
  TOAST_TOP_OFFSET,
} from '@/components/ui/sonner'
import { TooltipProvider } from '@/components/ui/tooltip'
import { SIDEBAR_COLLAPSED_WIDTH } from '@/layout'
import { DemoTransport } from '@/transport/demoTransport'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let hiddenSpy: ReturnType<typeof vi.spyOn> | null = null
let rafSpy: ReturnType<typeof vi.spyOn> | null = null
let cancelRafSpy: ReturnType<typeof vi.spyOn> | null = null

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
  opts: {
    dispatchReadiness: AgentBackendStatus['dispatch_readiness']
    primary: AgentBackendStatus['ui_status']['primary']
    installKind?: AgentBackendStatus['orthogonal']['installation']['kind']
    auth?: AgentBackendStatus['orthogonal']['auth']
  },
): AgentBackendStatus {
  const installation: AgentBackendStatus['orthogonal']['installation'] =
    opts.installKind === 'missing'
      ? { kind: 'missing' }
      : { kind: 'available', version: '1.0.0', resolved_path: `/usr/local/bin/${id}` }
  return {
    ...base,
    backend_id: id,
    display_name: id,
    dispatch_readiness: opts.dispatchReadiness,
    ui_status: {
      ...base.ui_status,
      primary: opts.primary,
    },
    orthogonal: {
      ...base.orthogonal,
      installation,
      auth: opts.auth ?? (opts.primary === 'ready' ? 'authenticated' : 'signed_out'),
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
    sidebarCollapsed: false,
    sidebarWidth: 240,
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
  if (rafSpy) {
    rafSpy.mockRestore()
    rafSpy = null
  }
  if (cancelRafSpy) {
    cancelRafSpy.mockRestore()
    cancelRafSpy = null
  }
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    sidecarOpen: false,
    cuaSnapshot: null,
    cuaError: null,
    lastCuaStopAck: null,
    sidebarCollapsed: false,
    sidebarWidth: 240,
  })
  vi.useRealTimers()
})

describe('D69/D70 Pure React + Zustand ToastHost & WKWebView occlusion regression suite', () => {
  it('1. removes all sonner imports & [data-sonner-toast] hacks while preserving zero-opacity:0 entrance keyframes and clean ChatMessageItem markup', async () => {
    const modName = ['node', 'fs'].join(':')
    const fsMod = (await import(/* @vite-ignore */ modName)) as {
      readFileSync: (p: string, enc: string) => string
    }
    const css = fsMod.readFileSync('src/index.css', 'utf8')
    const toastHostSrc = fsMod.readFileSync('src/components/ToastHost.tsx', 'utf8')
    const sonnerWrapperSrc = fsMod.readFileSync('src/components/ui/sonner.tsx', 'utf8')

    // Zero Sonner runtime imports in ToastHost.tsx and sonner.tsx
    expect(toastHostSrc).not.toMatch(/from\s+['"]sonner['"]/)
    const sonnerRuntimeImportRe = /^\s*(?:import|export)\s+(?!type\b)[^;\n]*\bfrom\s+['"]sonner['"]/gm
    expect(sonnerWrapperSrc).not.toMatch(sonnerRuntimeImportRe)
    // Zero obsolete [data-sonner-toast] workaround rules in index.css
    expect(css).not.toContain('[data-sonner-toast]')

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

  it('2. shares summarizeEngineReadiness across KPI strip (5/8, 3) and probeAllBackends -> trailing backend_updated in-place refresh', async () => {
    vi.useFakeTimers()
    const demo = new DemoTransport({ streamDelayMs: 0 })
    let backendStatusHandler: ((payload: StreamPayload, seq: number) => void) | null = null
    const origSubscribe = demo.subscribe.bind(demo)
    demo.subscribe = async (topic: StreamTopic, handlers, options) => {
      if (topic.kind === 'backend_status') {
        backendStatusHandler = handlers.onEvent
      }
      return origSubscribe(topic, handlers, options)
    }

    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
    const baseBackend = useAppStore.getState().backends[0]!

    // Construct 8 backends: 4 ready initially, 1 verifying (available + auth unknown), 3 action needed (2 unauth + 1 missing)
    const initialBackends: AgentBackendStatus[] = [
      makeBackend(baseBackend, 'eng-1', { dispatchReadiness: 'ready_direct', primary: 'ready' }),
      makeBackend(baseBackend, 'eng-2', { dispatchReadiness: 'ready_direct', primary: 'ready' }),
      makeBackend(baseBackend, 'eng-3', { dispatchReadiness: 'ready_relay', primary: 'ready' }),
      makeBackend(baseBackend, 'eng-4', { dispatchReadiness: 'ready_demo', primary: 'ready' }),
      makeBackend(baseBackend, 'eng-5', {
        dispatchReadiness: 'needs_login',
        primary: 'unauthenticated',
        installKind: 'available',
        auth: 'unknown',
      }),
      makeBackend(baseBackend, 'eng-6', { dispatchReadiness: 'needs_login', primary: 'unauthenticated' }),
      makeBackend(baseBackend, 'eng-7', { dispatchReadiness: 'quota_exhausted', primary: 'quota_exhausted' }),
      makeBackend(baseBackend, 'eng-8', {
        dispatchReadiness: 'not_installed',
        primary: 'not_installed',
        installKind: 'missing',
      }),
    ]

    const settledEng5 = makeBackend(baseBackend, 'eng-5', {
      dispatchReadiness: 'ready_direct',
      primary: 'ready',
      installKind: 'available',
      auth: 'authenticated',
    })
    const settledBackends = initialBackends.map((b) => (b.backend_id === 'eng-5' ? settledEng5 : b))

    const summary = summarizeEngineReadiness(settledBackends)
    expect(summary).toEqual({ ready: 5, total: 8, actionNeeded: 3, probing: 0 })

    const origCommand = demo.command.bind(demo)
    demo.command = async (cmd) => {
      if (cmd.op === 'probe_all_backends') {
        return { op: 'backends_probed', backends: initialBackends } as CommandResponse
      }
      return origCommand(cmd)
    }

    const container = await mountNode(
      <>
        <EnginesToolbarAndUpdates backends={settledBackends} searchQuery="" onSearchChange={() => {}} />
        <ToastHost />
      </>,
    )

    // KPI strip displays exact same 5/8 and 3 counts
    expect(container.querySelector('[data-kpi-pill="ready-engines"]')?.textContent).toContain('5/8')
    expect(container.querySelector('[data-kpi-pill="action-needed"]')?.textContent).toContain('3')

    // 1. probeAllBackends with 1 verifying backend emits probeScanningToast
    await act(async () => {
      await useAppStore.getState().probeAllBackends({ notify: true })
    })
    const scanningExpected = i18n.t('engines.probeScanningToast', {
      ready: 4,
      total: 8,
      probing: 1,
      actionNeeded: 4,
    })
    expect(useAppStore.getState().toasts).toHaveLength(1)
    expect(useAppStore.getState().toasts[0]?.replaceKey).toBe('engines:probe-complete')
    expect(useAppStore.getState().toasts[0]?.text).toBe(scanningExpected)
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(1)
    expect(document.querySelector('[data-slot="toast"]')?.textContent).toContain(scanningExpected)

    // 2. Trailing backend_updated stream event refreshes the same replaceKey toast in place to final 5/8, 3
    expect(backendStatusHandler).not.toBeNull()
    await act(async () => {
      backendStatusHandler!({ channel: 'backend_updated', backend: settledEng5 }, 999)
    })
    const finalExpected = i18n.t('engines.probeCompleteToast', {
      ready: 5,
      total: 8,
      actionNeeded: 3,
    })
    expect(useAppStore.getState().toasts).toHaveLength(1)
    expect(useAppStore.getState().toasts[0]?.replaceKey).toBe('engines:probe-complete')
    expect(useAppStore.getState().toasts[0]?.text).toBe(finalExpected)
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(1)
    expect(document.querySelector('[data-slot="toast"]')?.textContent).toContain(finalExpected)
    expect(document.querySelector('[data-slot="toast"]')?.textContent).not.toContain(scanningExpected)
  })

  it('3. with never-firing NO-OP requestAnimationFrame and document.hidden === true, BOTH wall-clock TTL and manual × dismiss unmount [data-slot="toast"] synchronously', async () => {
    vi.useFakeTimers()
    hiddenSpy = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true)
    rafSpy = vi.spyOn(window, 'requestAnimationFrame').mockImplementation(() => 1)
    cancelRafSpy = vi.spyOn(window, 'cancelAnimationFrame').mockImplementation(() => {})

    await mountNode(<ToastHost />)

    // A. Wall-clock TTL under 0 FPS (never-firing rAF) + hidden document dismisses without waiting on rAF
    await act(async () => {
      useAppStore.getState().pushToast({ tone: 'ok', text: 'Occluded TTL toast' })
    })
    expect(useAppStore.getState().toasts).toHaveLength(1)
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(1)

    await act(async () => {
      vi.advanceTimersByTime(TOAST_DURATION_MS)
    })
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(0)

    // B. Manual × click under 0 FPS (never-firing rAF) + hidden document unmounts DOM synchronously in 1 render cycle
    await act(async () => {
      useAppStore.getState().pushToast({ tone: 'info', text: 'Occluded manual dismiss toast' })
    })
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(1)
    const closeBtn = document.querySelector<HTMLButtonElement>('[data-toast-close]')
    expect(closeBtn).not.toBeNull()
    expect(closeBtn?.getAttribute('aria-label')).toBe(i18n.t('common.close'))

    await act(async () => {
      closeBtn!.click()
    })
    // ZERO timers advanced, ZERO rAF fired -> immediately gone from store AND DOM
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(0)
    expect(vi.getTimerCount()).toBe(0)

    // C. Verify zero leaked timers after replaceKey replacement, burst eviction (>4), and disposeTransport
    await act(async () => {
      useAppStore.getState().pushToast({ tone: 'info', text: 'Replace 1', replaceKey: 'k-clean' })
      useAppStore.getState().pushToast({ tone: 'info', text: 'Replace 2', replaceKey: 'k-clean' })
      for (let i = 0; i < 6; i += 1) {
        useAppStore.getState().pushToast({ tone: 'ok', text: `Burst ${i}` })
      }
    })
    // At most 2 rendered in ToastHost DOM even when store holds burst tail
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(2)

    await act(async () => {
      await useAppStore.getState().disposeTransport()
      useAppStore.setState({ toasts: [] })
    })
    expect(vi.getTimerCount()).toBe(0)
  })

  it('4. hover pause pauses ONLY normal timer when visible (never blocks hard TTL), supports F6 focus, and onAction dismisses synchronously', async () => {
    vi.useFakeTimers()
    hiddenSpy = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
    await mountNode(<ToastHost />)

    await act(async () => {
      useAppStore.getState().pushToast({ tone: 'ok', text: 'Hoverable toast' })
    })
    const pill = document.querySelector<HTMLElement>('[data-slot="toast"]')!
    expect(pill).not.toBeNull()

    // Hover at t = 1000ms -> pauses normal timer (3500ms)
    await act(async () => {
      vi.advanceTimersByTime(1000)
      pill.dispatchEvent(new MouseEvent('pointerover', { bubbles: true }))
      useAppStore.getState().setToastHoverPaused(useAppStore.getState().toasts[0]!.id, true)
    })

    // At t = 4500ms (> 3500ms normal TTL), toast stays visible because normal timer is paused
    await act(async () => {
      vi.advanceTimersByTime(3500)
    })
    expect(useAppStore.getState().toasts).toHaveLength(1)
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(1)

    // At t = 6500ms (hard TTL = Math.min(3500 + 3000, 8000)), hard wall-clock ceiling still dismisses it
    await act(async () => {
      vi.advanceTimersByTime(2000)
    })
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(0)
    expect(vi.getTimerCount()).toBe(0)

    // F6 focuses action/close button and clicking action dismisses synchronously before running callback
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
    const actionBtn = document.querySelector<HTMLButtonElement>('[data-toast-action]')!
    expect(actionBtn).not.toBeNull()

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'F6', bubbles: true }))
    })
    expect(document.activeElement).toBe(actionBtn)

    await act(async () => {
      actionBtn.click()
    })
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(document.querySelectorAll('[data-slot="toast"]')).toHaveLength(0)
    expect(actionRun).toHaveBeenCalledTimes(1)
    expect(vi.getTimerCount()).toBe(0)
  })

  it('5. centers top-center on main stage (with/without sidebar) and dynamically avoids horizontally overlapping CuaStatusCapsule', async () => {
    vi.useFakeTimers()
    await mountNode(
      <>
        <aside data-slot="sidebar" />
        <div data-slot="cua-capsule" />
        <ToastHost />
      </>,
    )
    await act(async () => {
      useAppStore.getState().pushToast({ tone: 'ok', text: 'Position probe toast' })
    })

    const toastHost = document.querySelector<HTMLElement>('[data-slot="toast-host"]')
    expect(toastHost).not.toBeNull()
    expect(toastHost?.getAttribute('data-toast-position')).toBe('top-center')
    expect(toastHost?.getAttribute('data-toast-top-offset')).toBe(String(TOAST_TOP_OFFSET))
    expect(toastHost?.style.top).toBe(`${TOAST_TOP_OFFSET}px`)
    // With sidebar mounted in jsdom (rect.width === 0), falls back to store sidebarWidth (240px)
    expect(toastHost?.style.left).toBe('240px')
    expect(toastHost?.style.right).toBe('0px')

    // Collapsing sidebar shifts mainLeft to SIDEBAR_COLLAPSED_WIDTH (56px)
    await act(async () => {
      useAppStore.setState({ sidebarCollapsed: true })
    })
    expect(toastHost?.style.left).toBe(`${SIDEBAR_COLLAPSED_WIDTH}px`)

    // Active CUA capsule with jsdom bottom=0 falls back deterministically to TOAST_CUA_TOP_OFFSET (108px)
    await act(async () => {
      useAppStore.setState({ cuaSnapshot: makeActiveCuaSnapshot(), sidecarOpen: false })
    })
    expect(toastHost?.getAttribute('data-toast-top-offset')).toBe(String(TOAST_CUA_TOP_OFFSET))
    expect(toastHost?.style.top).toBe(`${TOAST_CUA_TOP_OFFSET}px`)

    // Overlapping real-DOM capsule (bottom = 132px, left overlaps mainCenterX + 200) shifts to 140px
    const capsuleEl = document.querySelector<HTMLElement>('[data-slot="cua-capsule"]')!
    const rectSpy = vi.spyOn(capsuleEl, 'getBoundingClientRect').mockReturnValue({
      top: 48,
      bottom: 132,
      left: 500,
      right: 880,
      width: 380,
      height: 84,
      x: 500,
      y: 48,
      toJSON: () => ({}),
    })
    await act(async () => {
      useAppStore.setState({
        cuaSnapshot: { ...makeActiveCuaSnapshot(), status_summary: 'Expanded status text' },
      })
    })
    expect(toastHost?.getAttribute('data-toast-top-offset')).toBe('140')
    expect(toastHost?.style.top).toBe('140px')

    // Non-overlapping real-DOM capsule (far right beyond mainCenterX + 200) keeps default 52px
    rectSpy.mockReturnValue({
      top: 48,
      bottom: 132,
      left: 2000,
      right: 2380,
      width: 380,
      height: 84,
      x: 2000,
      y: 48,
      toJSON: () => ({}),
    })
    await act(async () => {
      useAppStore.setState({
        cuaSnapshot: { ...makeActiveCuaSnapshot(), status_summary: 'Far-right status text' },
      })
    })
    expect(toastHost?.getAttribute('data-toast-top-offset')).toBe(String(TOAST_TOP_OFFSET))
    rectSpy.mockRestore()

    // Opening sidecar hides floating CuaStatusCapsule -> stays 52px; closing restores 108px; clearing restores 52px
    await act(async () => {
      useAppStore.setState({ sidecarOpen: true })
    })
    expect(toastHost?.getAttribute('data-toast-top-offset')).toBe(String(TOAST_TOP_OFFSET))

    await act(async () => {
      useAppStore.setState({ sidecarOpen: false })
    })
    expect(toastHost?.getAttribute('data-toast-top-offset')).toBe(String(TOAST_CUA_TOP_OFFSET))

    await act(async () => {
      useAppStore.setState({ cuaSnapshot: null })
    })
    expect(toastHost?.getAttribute('data-toast-top-offset')).toBe(String(TOAST_TOP_OFFSET))

    // Without sidebar mounted, mainLeft falls back to 0px
    await mountNode(<ToastHost />)
    const noSidebarHost = document.querySelector<HTMLElement>('[data-slot="toast-host"]')
    expect(noSidebarHost?.style.left).toBe('0px')
  })

  it('6. B2 regression: in-flight probeAllBackends and post-probe settlement window are cleanly invalidated across disposeTransport and setClient with zero leaked timers', async () => {
    vi.useFakeTimers()

    // (a1) In-flight probeAllBackends -> disposeTransport() -> resolve stale promise -> 0 toasts, 0 timers
    const demoA = new DemoTransport({ streamDelayMs: 0 })
    const capturedA: { onEvent: ((payload: StreamPayload, seq: number) => void) | null } = { onEvent: null }
    const origSubA = demoA.subscribe.bind(demoA)
    demoA.subscribe = async (topic: StreamTopic, handlers, options) => {
      if (topic.kind === 'backend_status') capturedA.onEvent = handlers.onEvent
      return origSubA(topic, handlers, options)
    }
    await useAppStore.getState().setClient(demoA)
    await useAppStore.getState().bootstrap()
    const baseBackend = useAppStore.getState().backends[0]!
    const probingBackend = makeBackend(baseBackend, 'eng-probe-a', {
      dispatchReadiness: 'needs_login',
      primary: 'unauthenticated',
      installKind: 'available',
      auth: 'unknown',
    })
    const settledBackend = makeBackend(baseBackend, 'eng-probe-a', {
      dispatchReadiness: 'ready_direct',
      primary: 'ready',
      installKind: 'available',
      auth: 'authenticated',
    })

    let resolveProbeA!: (res: CommandResponse) => void
    const origCmdA = demoA.command.bind(demoA)
    demoA.command = async (cmd) => {
      if (cmd.op === 'probe_all_backends') {
        return new Promise<CommandResponse>((resolve) => {
          resolveProbeA = resolve
        })
      }
      return origCmdA(cmd)
    }

    const pendingProbeA = useAppStore.getState().probeAllBackends({ notify: true })
    await useAppStore.getState().disposeTransport()
    resolveProbeA({ op: 'backends_probed', backends: [probingBackend] } as CommandResponse)
    const resA = await pendingProbeA
    expect(resA).toBeNull()
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(vi.getTimerCount()).toBe(0)
    // Stale stream event from disposed client must also be ignored
    expect(capturedA.onEvent).not.toBeNull()
    capturedA.onEvent!({ channel: 'backend_updated', backend: settledBackend }, 500)
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(vi.getTimerCount()).toBe(0)

    // (a2) In-flight probeAllBackends -> setClient(nextClient) -> reject stale promise -> 0 toasts, 0 timers
    const demoB = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demoB)
    await useAppStore.getState().bootstrap()
    let rejectProbeB!: (err: Error) => void
    const origCmdB = demoB.command.bind(demoB)
    demoB.command = async (cmd) => {
      if (cmd.op === 'probe_all_backends') {
        return new Promise<CommandResponse>((_resolve, reject) => {
          rejectProbeB = reject
        })
      }
      return origCmdB(cmd)
    }
    const pendingProbeB = useAppStore.getState().probeAllBackends({ notify: true })
    const demoC = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demoC)
    rejectProbeB(new Error('stale probe failure'))
    const resB = await pendingProbeB
    expect(resB).toBeNull()
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(vi.getTimerCount()).toBe(0)

    // (b) Armed 15s post-probe settlement window -> setClient(demoD) -> backend_updated on new client emits NO stale toast & 0 timers
    const origCmdC = demoC.command.bind(demoC)
    demoC.command = async (cmd) => {
      if (cmd.op === 'probe_all_backends') {
        return { op: 'backends_probed', backends: [probingBackend] } as CommandResponse
      }
      return origCmdC(cmd)
    }
    await useAppStore.getState().bootstrap()
    await useAppStore.getState().probeAllBackends({ notify: true })
    expect(useAppStore.getState().toasts).toHaveLength(1)
    expect(vi.getTimerCount()).toBeGreaterThan(0)

    const demoD = new DemoTransport({ streamDelayMs: 0 })
    const capturedD: { onEvent: ((payload: StreamPayload, seq: number) => void) | null } = { onEvent: null }
    const origSubD = demoD.subscribe.bind(demoD)
    demoD.subscribe = async (topic: StreamTopic, handlers, options) => {
      if (topic.kind === 'backend_status') capturedD.onEvent = handlers.onEvent
      return origSubD(topic, handlers, options)
    }
    await useAppStore.getState().setClient(demoD)
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(vi.getTimerCount()).toBe(0)

    await useAppStore.getState().bootstrap()
    expect(capturedD.onEvent).not.toBeNull()
    capturedD.onEvent!({ channel: 'backend_updated', backend: settledBackend }, 777)
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(vi.getTimerCount()).toBe(0)
  })
})
