// V411-UI-FINAL Regression Suite:
// - V410 §3 (INV-V410-SEC3-01, 02, 06, 07): Clamped overlay projection, <=64 uniform downsampling,
//   pointer-capture drag state machine, ghost <polyline data-live-drag-preview>, same-epoch sequence
//   advance, epoch/target drift abort, <2 distinct-point collapse abort, pointercancel, annotateMode safety.
// - V410 §10 (INV-V410-SEC10-01, 03, 04, 05, 06): Non-hidden xterm host, concrete token resolution
//   (0 var() strings), interactive shell initial_label across all 4 UI call sites, \r confirmed clear
//   preserving input on start/write failure, subscribe-before-commit rollback & onError in store.ts.
// - V410 §11 (INV-V410-SEC11-05..08): 3-class worktree badges, current badge, fail-closed reclaim
//   button visibility, BranchWorktreePopover deduplication + current-only active-turn guard,
//   worktreeGitHubSlice non-current sibling branch isolation.
// - D1.4 / D13.1 / D13.3 + 4.12.0 Version Parity: 7-locale short sidebar search placeholders,
//   preserved descriptive aria-label, compact 240px sidebar layout, 7-locale parity (3,114 keys),
//   0 FORBIDDEN_RE, 0 Latin CJK leaks, and 4.12.0 version alignment.
// @vitest-environment happy-dom
import { act, type ReactElement } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  ImagePoint,
  PtySessionSummary,
  WorkspaceScope,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import uiPackageJson from '../package.json'
import { APP_VERSION, DEFAULT_APP_VERSION } from '@/lib/appVersion'
import {
  downsampleDragPoints,
  mapOverlayPointToImagePointClamped,
  MAX_BROWSER_DRAG_POINTS,
} from '@/lib/browserViewport'
import { useAppStore } from '@/store'
import { selectGitSearchBucket } from '@/stores/gitSearchSlice'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException } from '@/transport/client'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { PtyDrawer } from '@/components/shell/PtyDrawer'
import { CommandPalette } from '@/components/shell/CommandPalette'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'
import { BranchWorktreePopover } from '@/components/views/BranchWorktreePopover'
import { SidebarSessionsList } from '@/components/shell/SidebarSessionsList'
import { TooltipProvider } from '@/components/ui/tooltip'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized|SharedCheckout|QuotaReserveGate)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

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

async function flushMicrotasks(rounds = 6): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

function setInputValue(el: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')!.set!
  setter.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
}

function makePointerEvent(
  type: 'pointerdown' | 'pointermove' | 'pointerup' | 'pointercancel',
  init: { pointerId: number; button: number; clientX: number; clientY: number },
): Event {
  const Ctor = typeof PointerEvent === 'function' ? PointerEvent : MouseEvent
  const ev = new Ctor(type, {
    bubbles: true,
    cancelable: true,
    button: init.button,
    clientX: init.clientX,
    clientY: init.clientY,
  })
  Object.defineProperty(ev, 'pointerId', { value: init.pointerId, configurable: true })
  return ev
}

function flattenKeys(obj: unknown, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  if (!obj || typeof obj !== 'object') return out
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    const next = prefix ? `${prefix}.${k}` : k
    if (typeof v === 'string') {
      out[next] = v
    } else if (v && typeof v === 'object') {
      Object.assign(out, flattenKeys(v, next))
    }
  }
  return out
}

async function setupDemoStore(lang: LocaleCode = 'zh-CN'): Promise<{
  demo: DemoTransport
  sessionId: string
}> {
  await i18n.changeLanguage(lang)
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  const sessionId = useAppStore.getState().activeSessionId ?? useAppStore.getState().sessions[0]!.session_id
  await act(async () => {
    await useAppStore.getState().selectSession(sessionId)
  })
  return { demo, sessionId }
}

beforeEach(() => {
  localStorage.clear()
})

afterEach(async () => {
  vi.useRealTimers()
  vi.restoreAllMocks()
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
})

describe('V410 §3 (INV-V410-SEC3-01, 02, 06, 07): Live Canvas Atomic Drag', () => {
  it('INV-V410-SEC3-01 & 02 (pure math): clamps edge drags inside valid integer bounds and uniformly downsamples <= 64 points preserving endpoints', () => {
    const rect = { left: 0, top: 0, width: 1280, height: 720 }
    const vp = { width: 1280, height: 750 }

    // Clamped edge coordinates (left letterbox / past bottom-right corner) map to valid image bounds
    const leftEdge = mapOverlayPointToImagePointClamped(-50, -20, rect, vp)
    expect(leftEdge).toEqual({ x: 0.5, y: 0.5, width: 1280, height: 750 })
    const rightEdge = mapOverlayPointToImagePointClamped(1500, 999, rect, vp)
    expect(rightEdge).toEqual({ x: 1279.5, y: 749.5, width: 1280, height: 750 })

    // Deduplicates adjacent identical pixels and uniformly downsamples > 64 points while keeping first & last
    const raw: ImagePoint[] = []
    for (let i = 0; i < 200; i += 1) {
      const pt = { x: 10.5 + i * 2, y: 20.5 + i, width: 1280, height: 750 }
      raw.push(pt)
      if (i % 5 === 0) raw.push({ ...pt }) // duplicate adjacent pixel
    }
    const downsampled = downsampleDragPoints(raw)
    expect(downsampled.length).toBe(MAX_BROWSER_DRAG_POINTS)
    expect(downsampled[0]).toEqual(raw[0])
    expect(downsampled[downsampled.length - 1]).toEqual(raw[raw.length - 1])

    // Identical clamped points collapse to 1 point (< 2)
    const collapsed = downsampleDragPoints([
      { x: 0.5, y: 0.5, width: 1280, height: 750 },
      { x: 0.5, y: 0.5, width: 1280, height: 750 },
    ])
    expect(collapsed).toHaveLength(1)
  })

  it('INV-V410-SEC3-01, 02, 06, 07: captures pointer, renders ghost stroke, dispatches atomic drag with latest same-epoch frame, aborts on epoch/target drift or <2 collapsed points or cancel, and keeps <4px click & annotateMode intact', async () => {
    const { demo } = await setupDemoStore('en')
    const cmdSpy = vi.spyOn(demo, 'command')

    const el = await mountNode(<BrowserCuaSidecar isVisible />)
    await flushMicrotasks(10)

    const overlay = el.querySelector<SVGSVGElement>('[data-slot="browser-overlay"]')!
    expect(overlay).not.toBeNull()

    vi.spyOn(overlay, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1280,
      bottom: 750,
      width: 1280,
      height: 750,
      toJSON: () => ({}),
    })

    const capturedIds: number[] = []
    const releasedIds: number[] = []
    Object.defineProperty(overlay, 'setPointerCapture', {
      value: (id: number) => capturedIds.push(id),
      configurable: true,
    })
    Object.defineProperty(overlay, 'hasPointerCapture', {
      value: (id: number) => capturedIds.includes(id) && !releasedIds.includes(id),
      configurable: true,
    })
    Object.defineProperty(overlay, 'releasePointerCapture', {
      value: (id: number) => releasedIds.push(id),
      configurable: true,
    })

    // 1. Live drag >= 4px with same-epoch sequence advance mid-drag -> ghost stroke appears, clears on pointerup, dispatches 1 drag RPC with latest sequence & 0 click RPCs
    cmdSpy.mockClear()
    const initialFrame = useAppStore.getState().browserFrame!
    expect(initialFrame).not.toBeNull()

    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerdown', { pointerId: 21, button: 0, clientX: 100, clientY: 120 }))
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 21, button: 0, clientX: 160, clientY: 180 }))
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 21, button: 0, clientX: 240, clientY: 250 }))
    })
    expect(capturedIds).toContain(21)
    const ghost = overlay.querySelector('[data-live-drag-preview]')
    expect(ghost).not.toBeNull()
    expect(ghost?.getAttribute('points')).toContain('100,120')
    expect(ghost?.getAttribute('points')).toContain('240,250')

    // Advance sequence within the SAME document_epoch & target_generation (live screencast frame arrived mid-drag!)
    const advancedFrame = {
      ...initialFrame,
      frame_id: {
        ...initialFrame.frame_id,
        sequence: initialFrame.frame_id.sequence + 3,
      },
    }
    await act(async () => {
      useAppStore.setState({ browserFrame: advancedFrame })
    })

    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerup', { pointerId: 21, button: 0, clientX: 300, clientY: 290 }))
      overlay.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, clientX: 300, clientY: 290 }))
    })
    await flushMicrotasks()

    expect(releasedIds).toContain(21)
    expect(overlay.querySelector('[data-live-drag-preview]')).toBeNull()

    const dragCalls = cmdSpy.mock.calls
      .map(([c]) => c)
      .filter((c) => c.op === 'dispatch_browser_input' && c.action.kind === 'drag')
    const clickCalls = cmdSpy.mock.calls
      .map(([c]) => c)
      .filter((c) => c.op === 'dispatch_browser_input' && c.action.kind === 'click')
    expect(dragCalls).toHaveLength(1)
    expect(clickCalls).toHaveLength(0)
    if (dragCalls[0].op === 'dispatch_browser_input' && dragCalls[0].action.kind === 'drag') {
      expect(dragCalls[0].action.frame_id.sequence).toBe(advancedFrame.frame_id.sequence)
      expect(dragCalls[0].action.points.length).toBeGreaterThanOrEqual(2)
      expect(dragCalls[0].action.points.length).toBeLessThanOrEqual(64)
      expect(dragCalls[0].action.points[0]).toEqual({ x: 100.5, y: 120.5, width: 1280, height: 750 })
      expect(dragCalls[0].action.points[dragCalls[0].action.points.length - 1]).toEqual({
        x: 300.5,
        y: 290.5,
        width: 1280,
        height: 750,
      })
    }

    // 2. Navigation mid-drag (document_epoch drifted) -> aborts cleanly with 0 RPCs
    cmdSpy.mockClear()
    const baseFrame2 = useAppStore.getState().browserFrame!
    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerdown', { pointerId: 22, button: 0, clientX: 80, clientY: 80 }))
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 22, button: 0, clientX: 180, clientY: 160 }))
    })
    await act(async () => {
      useAppStore.setState({
        browserFrame: {
          ...baseFrame2,
          frame_id: {
            ...baseFrame2.frame_id,
            document_epoch: baseFrame2.frame_id.document_epoch + 1,
          },
        },
      })
    })
    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerup', { pointerId: 22, button: 0, clientX: 200, clientY: 190 }))
      overlay.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, clientX: 200, clientY: 190 }))
    })
    await flushMicrotasks()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'dispatch_browser_input')).toHaveLength(0)

    // 3. Target generation drift mid-drag -> aborts cleanly with 0 RPCs
    cmdSpy.mockClear()
    const baseFrame3 = useAppStore.getState().browserFrame!
    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerdown', { pointerId: 23, button: 0, clientX: 90, clientY: 90 }))
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 23, button: 0, clientX: 140, clientY: 150 }))
      useAppStore.setState({
        browserFrame: {
          ...baseFrame3,
          frame_id: {
            ...baseFrame3.frame_id,
            target_generation: baseFrame3.frame_id.target_generation + 1,
          },
        },
      })
    })
    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerup', { pointerId: 23, button: 0, clientX: 160, clientY: 160 }))
    })
    await flushMicrotasks()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'dispatch_browser_input')).toHaveLength(0)

    // 4. Clamped drag where all points collapse to a single pixel (< 2 distinct points) -> aborts cleanly with 0 RPCs
    cmdSpy.mockClear()
    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerdown', { pointerId: 24, button: 0, clientX: -30, clientY: -30 }))
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 24, button: 0, clientX: -10, clientY: -10 }))
      overlay.dispatchEvent(makePointerEvent('pointerup', { pointerId: 24, button: 0, clientX: -5, clientY: -5 }))
    })
    await flushMicrotasks()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'dispatch_browser_input')).toHaveLength(0)

    // 5. pointercancel releases capture, clears ghost stroke, emits 0 RPCs
    cmdSpy.mockClear()
    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerdown', { pointerId: 25, button: 0, clientX: 100, clientY: 100 }))
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 25, button: 0, clientX: 180, clientY: 180 }))
    })
    expect(overlay.querySelector('[data-live-drag-preview]')).not.toBeNull()
    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointercancel', { pointerId: 25, button: 0, clientX: 180, clientY: 180 }))
    })
    expect(releasedIds).toContain(25)
    expect(overlay.querySelector('[data-live-drag-preview]')).toBeNull()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'dispatch_browser_input')).toHaveLength(0)

    // 6. < 4px movement dispatches normal Click and 0 Drag RPCs
    cmdSpy.mockClear()
    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerdown', { pointerId: 26, button: 0, clientX: 400, clientY: 300 }))
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 26, button: 0, clientX: 401, clientY: 301 }))
      overlay.dispatchEvent(makePointerEvent('pointerup', { pointerId: 26, button: 0, clientX: 401, clientY: 301 }))
      overlay.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, clientX: 401, clientY: 301 }))
    })
    await flushMicrotasks()
    expect(
      cmdSpy.mock.calls.filter(([c]) => c.op === 'dispatch_browser_input' && c.action.kind === 'click'),
    ).toHaveLength(1)
    expect(
      cmdSpy.mock.calls.filter(([c]) => c.op === 'dispatch_browser_input' && c.action.kind === 'drag'),
    ).toHaveLength(0)
  })
})

describe('V410 §10 (INV-V410-SEC10-01, 03, 04, 05, 06): Managed PTY Mount, Tokens, Interactive Shell, \\r Confirmed Clear & Subscribe-Before-Commit', () => {
  it('INV-V410-SEC10-03: resolves concrete terminal fontFamily & theme colors with 0 var() strings, never hides pty-xterm-host with display:none, and schedules rAF fit+refresh', async () => {
    await setupDemoStore('en')
    useAppStore.setState({ ptyDrawerOpen: true })
    const el = await mountNode(<PtyDrawer />)

    const host = el.querySelector<HTMLDivElement>('[data-slot="pty-xterm-host"]')!
    expect(host).not.toBeNull()
    expect(host.className.split(/\s+/)).not.toContain('hidden')
    expect(host.className).toContain('invisible')
    expect(host.className).toContain('absolute')
    expect(host.className).toContain('inset-0')

    // Static source invariants: PtyDrawer NEVER passes literal `var(--mono)` to xterm Terminal,
    // resolves --mono/--page/--ink/--ink-2 via getComputedStyle, and schedules rAF fit + refresh.
    const fsSpecifier = 'node:fs'
    const fsMod = (await import(/* @vite-ignore */ fsSpecifier)) as {
      readFileSync: (p: string, enc: string) => string
    }
    const ptySrc = fsMod.readFileSync('src/components/shell/PtyDrawer.tsx', 'utf8')
    expect(ptySrc).not.toContain("fontFamily: 'var(--mono)'")
    expect(ptySrc).toContain('resolveTerminalFontFamily(hostEl)')
    expect(ptySrc).toContain('resolveTerminalTheme(hostEl)')
    expect(ptySrc).toContain("getPropertyValue(tokenName)")
    expect(ptySrc).toContain('requestAnimationFrame')
    expect(ptySrc).toContain('fitAddon.fit()')
    expect(ptySrc).toContain('instance.refresh(0, Math.max(0, instance.rows - 1))')
  })

  it('INV-V410-SEC10-01, 04, 05: passes initial_label="interactive" at all 4 UI sites, sends \\r, and preserves input on start/write failure', async () => {
    const { demo } = await setupDemoStore('en')
    const cmdSpy = vi.spyOn(demo, 'command')

    // 1. CommandPalette entry passes initial_label: 'interactive'
    useAppStore.setState({ commandPaletteOpen: true, ptyDrawerOpen: false })
    await mountNode(<CommandPalette />)
    await act(async () => {
      document.querySelector<HTMLElement>('[data-cmd-open-pty]')!.click()
    })
    await flushMicrotasks()
    expect(
      cmdSpy.mock.calls.some(([c]) => c.op === 'start_pty_session' && c.initial_label === 'interactive'),
    ).toBe(true)

    // 2. PtyDrawer: start btn, new tab btn, and handleRun all pass initial_label: 'interactive' + \r confirmed clear
    const drawerEl = await mountNode(<PtyDrawer />)
    cmdSpy.mockClear()

    // New tab button passes initial_label: 'interactive'
    await act(async () => {
      drawerEl.querySelector<HTMLButtonElement>('[data-pty-new-tab-btn]')!.click()
    })
    await flushMicrotasks()
    expect(
      cmdSpy.mock.calls.some(([c]) => c.op === 'start_pty_session' && c.initial_label === 'interactive'),
    ).toBe(true)

    // handleRun sends \r (NOT \n) and clears input ONLY on confirmed write === true
    cmdSpy.mockClear()
    const input = drawerEl.querySelector<HTMLInputElement>('[data-pty-input]')!
    await act(async () => {
      setInputValue(input, 'make test')
    })
    await act(async () => {
      drawerEl.querySelector<HTMLButtonElement>('[data-pty-send-btn]')!.click()
    })
    await flushMicrotasks()
    expect(
      cmdSpy.mock.calls.some(([c]) => c.op === 'write_pty_input' && c.data === 'make test\r'),
    ).toBe(true)
    expect(input.value).toBe('')

    // 3. When write_pty_input fails -> input text MUST be preserved!
    const origCmd = demo.command.bind(demo)
    cmdSpy.mockImplementationOnce(async (req) => {
      if (req.op === 'write_pty_input') {
        throw new ProtocolErrorException({
          code: 'policy_hard_refusal',
          message: 'Blocked in ReadOnlyPlan',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origCmd(req)
    })
    await act(async () => {
      setInputValue(input, 'make verify-keep')
    })
    await act(async () => {
      drawerEl.querySelector<HTMLButtonElement>('[data-pty-send-btn]')!.click()
    })
    await flushMicrotasks()
    expect(input.value).toBe('make verify-keep')

    // 4. Terminate active PTY -> Start button passes initial_label: 'interactive', and handleRun preserves input if start_pty_session fails
    await act(async () => {
      await useAppStore.getState().terminatePtySession(false)
    })
    await flushMicrotasks()
    cmdSpy.mockClear()
    cmdSpy.mockImplementationOnce(async (req) => {
      if (req.op === 'start_pty_session') {
        throw new ProtocolErrorException({
          code: 'rate_limited',
          message: 'No PTY slots available',
          retryable: true,
          recovery_action: { kind: 'retry' },
        })
      }
      return origCmd(req)
    })
    await act(async () => {
      setInputValue(input, 'echo stay-here')
    })
    await act(async () => {
      drawerEl.querySelector<HTMLButtonElement>('[data-pty-send-btn]')!.click()
    })
    await flushMicrotasks()
    expect(input.value).toBe('echo stay-here')
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'write_pty_input')).toBe(false)

    // Start Session button passes initial_label: 'interactive'
    cmdSpy.mockClear()
    await act(async () => {
      drawerEl.querySelector<HTMLButtonElement>('[data-pty-start-btn]')!.click()
    })
    await flushMicrotasks()
    expect(
      cmdSpy.mock.calls.some(([c]) => c.op === 'start_pty_session' && c.initial_label === 'interactive'),
    ).toBe(true)
  })

  it('INV-V410-SEC10-06: attachPtySession subscribes BEFORE committing ptyTabs, rolls back & terminates orphan PTY on subscribe failure, and wires onError', async () => {
    const { demo } = await setupDemoStore('en')
    const cmdSpy = vi.spyOn(demo, 'command')
    const subSpy = vi.spyOn(demo, 'subscribe')

    const ptyStub: PtySessionSummary = {
      pty_session_id: 'pty-orphan-guard-1',
      session_id: useAppStore.getState().activeSessionId,
      workspace_scope_id: null,
      title: 'zsh',
      state: 'running',
      dimensions: { cols: 100, rows: 24 },
      started_at_ms: Date.now(),
    }

    // 1. Subscribe failure -> MUST NOT leave running orphan tab in ptyTabs AND best-effort terminates backend PTY
    subSpy.mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'rate_limited',
        message: 'Too many active streams',
        retryable: true,
        recovery_action: { kind: 'retry' },
      }),
    )
    useAppStore.setState({ ptyTabs: [], activePtyTabId: null, ptySession: null, toasts: [] })

    const attached = await useAppStore.getState().attachPtySession(ptyStub, 'interactive')
    expect(attached).toBeNull()
    expect(useAppStore.getState().ptyTabs).toHaveLength(0)
    expect(useAppStore.getState().ptySession).toBeNull()
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'err')).toBe(true)
    expect(
      cmdSpy.mock.calls.some(
        ([c]) => c.op === 'terminate_pty_session' && c.pty_session_id === 'pty-orphan-guard-1' && c.force === true,
      ),
    ).toBe(true)

    // 2. Subscribe succeeds and captures onError handler; firing onError reports interruption cleanly
    let capturedOnError: ((err: unknown) => void) | undefined
    const origSub = demo.subscribe.bind(demo)
    subSpy.mockImplementationOnce(async (topic, handlers, opts) => {
      capturedOnError = handlers.onError as ((err: unknown) => void) | undefined
      // Prove ptyTabs has NOT been committed yet before subscribe finishes!
      expect(useAppStore.getState().ptyTabs.some((t) => t.id === 'pty-ok-2')).toBe(false)
      return origSub(topic, handlers, opts)
    })

    const ptyOk: PtySessionSummary = { ...ptyStub, pty_session_id: 'pty-ok-2' }
    const okRes = await useAppStore.getState().attachPtySession(ptyOk, 'interactive')
    expect(okRes?.pty_session_id).toBe('pty-ok-2')
    expect(useAppStore.getState().ptyTabs.some((t) => t.id === 'pty-ok-2')).toBe(true)
    expect(typeof capturedOnError).toBe('function')

    useAppStore.setState({ toasts: [] })
    capturedOnError?.(
      new ProtocolErrorException({
        code: 'backend_unavailable',
        message: 'PTY stream interrupted',
        retryable: true,
        recovery_action: { kind: 'retry' },
      }),
    )
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'err')).toBe(true)
  })
})

describe('V410 §11 (INV-V410-SEC11-05..08): 3-Class Worktree Labels, Reclaim Safety, Popover Deduplication & Sibling Branch Isolation', () => {
  it('INV-V410-SEC11-05 & 06: renders 3-class worktree labels + Current badge and hides reclaim button on primary, linked, current active managed, and blocked worktrees', async () => {
    await setupDemoStore('zh-CN')
    const scopeId = 'git-v411-sec11-scope'
    const worktrees: WorktreeSummary[] = [
      {
        worktree_id: 'wt-linked-current',
        workspace_scope_id: scopeId,
        kind: 'shared_checkout',
        branch_name: 'qa-new410',
        head_oid: 'aaa1111',
        display_label: 'qa-new410',
        lifecycle: { kind: 'active' },
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: [],
        is_main: false,
        is_current: true,
      },
      {
        worktree_id: 'wt-primary-main',
        workspace_scope_id: scopeId,
        kind: 'shared_checkout',
        branch_name: 'main',
        head_oid: 'bbb2222',
        display_label: 'main',
        lifecycle: { kind: 'active' },
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: [],
        is_main: true,
        is_current: false,
      },
      {
        worktree_id: 'wt-managed-current',
        workspace_scope_id: scopeId,
        kind: 'managed_worktree',
        branch_name: 'feat/current-managed',
        head_oid: 'ccc3333',
        display_label: 'feat/current-managed',
        lifecycle: { kind: 'active' },
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: [],
        is_main: false,
        is_current: true,
      },
      {
        worktree_id: 'wt-managed-blocked',
        workspace_scope_id: scopeId,
        kind: 'managed_worktree',
        branch_name: 'feat/blocked',
        head_oid: 'ddd4444',
        display_label: 'feat/blocked',
        lifecycle: { kind: 'active' },
        active_turn_count: 1,
        destructive_git_blocked: true,
        active_leases: [],
        is_main: false,
        is_current: false,
      },
      {
        worktree_id: 'wt-managed-reclaimable',
        workspace_scope_id: scopeId,
        kind: 'managed_worktree',
        branch_name: 'feat/safe-reclaim',
        head_oid: 'eee5555',
        display_label: 'feat/safe-reclaim',
        lifecycle: { kind: 'active' },
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: [],
        is_main: false,
        is_current: false,
      },
    ]

    vi.spyOn(useAppStore.getState(), 'refreshWorktrees').mockResolvedValue(worktrees)
    vi.spyOn(useAppStore.getState(), 'resolveWorkspaceGitRemote').mockResolvedValue(null)
    useAppStore.setState((s) => ({
      worktreesByScope: { ...s.worktreesByScope, [scopeId]: worktrees },
      gitRemoteLoadedByScope: { ...s.gitRemoteLoadedByScope, [scopeId]: true },
    }))

    const el = await mountNode(
      <WorktreeGitHubPanel
        workspace={{
          kind: 'git_repo',
          scope_id: scopeId,
          display_name: 'qa-new410',
          branch: 'qa-new410',
          dirty_count: 0,
          common_dir_hash: 'b'.repeat(64),
        }}
      />,
    )

    // Role labels
    expect(el.querySelector('[data-worktree-role-badge="wt-linked-current"]')?.textContent).toContain('关联工作树')
    expect(el.querySelector('[data-worktree-role-badge="wt-primary-main"]')?.textContent).toContain('主工作目录')
    expect(el.querySelector('[data-worktree-role-badge="wt-managed-reclaimable"]')?.textContent).toContain('独立工作树')

    // Current badges
    expect(el.querySelector('[data-worktree-current-badge="wt-linked-current"]')?.textContent).toContain('当前')
    expect(el.querySelector('[data-worktree-current-badge="wt-primary-main"]')).toBeNull()
    expect(el.querySelector('[data-worktree-current-badge="wt-managed-current"]')?.textContent).toContain('当前')

    // Reclaim button visibility: ONLY wt-managed-reclaimable renders the red reclaim button!
    expect(el.querySelector('[data-worktree-reclaim-btn="wt-linked-current"]')).toBeNull()
    expect(el.querySelector('[data-worktree-reclaim-btn="wt-primary-main"]')).toBeNull()
    expect(el.querySelector('[data-worktree-reclaim-btn="wt-managed-current"]')).toBeNull()
    expect(el.querySelector('[data-worktree-reclaim-btn="wt-managed-blocked"]')).toBeNull()
    expect(el.querySelector('[data-worktree-reclaim-btn="wt-managed-reclaimable"]')).not.toBeNull()

    // Legacy fail-closed check: managed_worktree at index 0 with is_current omitted MUST NOT be reclaimable!
    const legacyWorktrees: WorktreeSummary[] = [
      {
        worktree_id: 'wt-legacy-managed-idx0',
        workspace_scope_id: scopeId,
        kind: 'managed_worktree',
        branch_name: 'feat/legacy-active',
        head_oid: 'fff6666',
        display_label: 'feat/legacy-active',
        lifecycle: { kind: 'active' },
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: [],
      },
    ]
    await act(async () => {
      useAppStore.setState((s) => ({
        worktreesByScope: { ...s.worktreesByScope, [scopeId]: legacyWorktrees },
      }))
    })
    await flushMicrotasks()
    expect(el.querySelector('[data-worktree-current-badge="wt-legacy-managed-idx0"]')).not.toBeNull()
    expect(el.querySelector('[data-worktree-reclaim-btn="wt-legacy-managed-idx0"]')).toBeNull()
  })

  it('INV-V410-SEC11-07: BranchWorktreePopover preserves main alongside qa-new410, isolates sibling active turns, and switchWorktreeBranch on non-current sibling never overwrites current branch', async () => {
    const { demo, sessionId } = await setupDemoStore('en')
    const commonHash = 'a'.repeat(64)
    const qaScope: WorkspaceScope = {
      kind: 'git_repo',
      scope_id: 'git-qa-new410',
      display_name: 'qa-new410-dir',
      branch: 'qa-new410',
      dirty_count: 0,
      common_dir_hash: commonHash,
    }
    const mainScope: WorkspaceScope = {
      kind: 'git_repo',
      scope_id: 'git-main-primary',
      display_name: 'main-primary-dir',
      branch: 'main',
      dirty_count: 0,
      common_dir_hash: commonHash,
    }
    const scopeWts: WorktreeSummary[] = [
      {
        worktree_id: 'wt-qa',
        workspace_scope_id: qaScope.scope_id,
        kind: 'shared_checkout',
        branch_name: 'qa-new410',
        head_oid: '1111111',
        display_label: 'qa-new410-dir',
        lifecycle: { kind: 'active' },
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: [],
        is_main: false,
        is_current: true,
      },
      {
        worktree_id: 'wt-main',
        workspace_scope_id: qaScope.scope_id,
        kind: 'shared_checkout',
        branch_name: 'main',
        head_oid: '2222222',
        display_label: 'main-primary-dir',
        lifecycle: { kind: 'active' },
        active_turn_count: 1,
        destructive_git_blocked: true,
        active_leases: [],
        is_main: true,
        is_current: false,
      },
    ]

    vi.spyOn(useAppStore.getState(), 'refreshWorktrees').mockResolvedValue(scopeWts)
    vi.spyOn(useAppStore.getState(), 'refreshGitWorkingStatus').mockResolvedValue(null)
    vi.spyOn(useAppStore.getState(), 'listGitBranches').mockResolvedValue([])
    useAppStore.setState((s) => ({
      boundWorkspaces: [qaScope, mainScope],
      worktreesByScope: { ...s.worktreesByScope, [qaScope.scope_id]: scopeWts },
      gitSearchByScope: {
        ...s.gitSearchByScope,
        [qaScope.scope_id]: {
          ...selectGitSearchBucket(s.gitSearchByScope, qaScope.scope_id),
          gitStatus: {
            workspace_scope_id: qaScope.scope_id,
            branch: 'qa-new410',
            head_oid: '1111111',
            ahead: 0,
            behind: 0,
            entries: [],
            truncated: false,
          },
          branches: [
            { name: 'qa-new410', is_current: true, is_remote: false, head_oid: '1111111', upstream: null, ahead: 0, behind: 0 },
            { name: 'feat/other', is_current: false, is_remote: false, head_oid: '3333333', upstream: null, ahead: 0, behind: 0 },
          ],
        },
      },
      ideGitStatusByScope: {
        ...s.ideGitStatusByScope,
        [qaScope.scope_id]: {
          workspace_scope_id: qaScope.scope_id,
          branch: 'qa-new410',
          head_oid: '1111111',
          ahead: 0,
          behind: 0,
          entries: [],
          truncated: false,
        },
      },
    }))

    const el = await mountNode(
      <BranchWorktreePopover
        sessionId={sessionId}
        scopeId={qaScope.scope_id}
        workspace={qaScope}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await flushMicrotasks()

    const pop = document.body.querySelector('[data-slot="branch-worktree-popover"]')!
    expect(pop).not.toBeNull()
    // Both qa-new410 AND main appear (zero shared_checkout collapse!)
    expect(pop.querySelector(`[data-branch-worktree-item="${qaScope.scope_id}"]`)).not.toBeNull()
    expect(pop.querySelector(`[data-branch-worktree-item="${mainScope.scope_id}"]`)).not.toBeNull()
    // Sibling wt-main active turn MUST NOT falsely block local branch switching on current qa-new410
    expect(pop.querySelector('[data-branch-active-turn-guard]')).toBeNull()
    const branchBtn = pop.querySelector<HTMLButtonElement>('[data-branch-local-item="feat/other"]')!
    expect(branchBtn.disabled).toBe(false)

    // switchWorktreeBranch on non-current sibling wt-main (is_current: false) MUST NOT overwrite current checkout branch 'qa-new410'
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'switch_worktree_branch' && req.worktree_id === 'wt-main') {
        return {
          op: 'worktree_switched',
          worktree: {
            ...scopeWts[1],
            branch_name: req.branch_name,
            is_current: false,
            is_main: true,
          },
        }
      }
      return origCmd(req)
    })

    await act(async () => {
      await useAppStore.getState().switchWorktreeBranch('wt-main', qaScope.scope_id, 'release/v4')
    })
    await flushMicrotasks()
    expect(useAppStore.getState().gitSearchByScope[qaScope.scope_id]?.gitStatus?.branch).toBe('qa-new410')
    expect(useAppStore.getState().ideGitStatusByScope[qaScope.scope_id]?.branch).toBe('qa-new410')
  })
})

describe('D1.4 / D13.1 / D13.3 + INV-V410-SEC11-08: 7-Locale Sidebar Search Zero Truncation, Locale Parity & 4.12.0 Version Parity', () => {
  it('locks crisp 7-locale sidebar search placeholders, preserves full descriptive aria-label, and applies compact narrow-sidebar classes', async () => {
    const expectedPlaceholders: Record<LocaleCode, string> = {
      en: 'Search...',
      ja: '検索...',
      'zh-CN': '搜索...',
      'zh-TW': '搜尋...',
      es: 'Buscar...',
      fr: 'Rechercher...',
      pt: 'Buscar...',
    }

    await setupDemoStore('en')
    for (const [lang, expectedPlaceholder] of Object.entries(expectedPlaceholders) as Array<[LocaleCode, string]>) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      const el = await mountNode(<SidebarSessionsList />)
      const inp = el.querySelector<HTMLInputElement>('[data-sidebar-search-input]')!
      expect(inp, `${lang} search input`).not.toBeNull()
      expect(inp.placeholder, `${lang} short placeholder`).toBe(expectedPlaceholder)
      expect(inp.getAttribute('aria-label'), `${lang} descriptive aria-label`).toBe(
        ALL_LOCALES[lang].sidebar.searchSessions,
      )
      expect(inp.getAttribute('aria-label'), `${lang} distinct from short placeholder`).not.toBe(inp.placeholder)

      const inputShell = inp.closest('[data-slot="input"]')
      expect(inputShell?.className).toContain('px-2')
      expect(inputShell?.className).toContain('gap-1.5')
      const actionsGroup = el.querySelector('[data-slot="sidebar-search-actions"]')
      expect(actionsGroup?.className).toContain('gap-0.5')
      const actionButtons = actionsGroup?.querySelectorAll('button') ?? []
      expect(actionButtons.length).toBe(3)
      for (const btn of actionButtons) {
        expect(btn.className).toContain('size-6')
      }
    }
  })

  it('enforces 7-locale key parity (3,131 keys), 0 FORBIDDEN_RE, 0 Latin CJK leaks, and 4.14.0 version parity', () => {
    expect(DEFAULT_APP_VERSION).toBe('4.14.0')
    expect(APP_VERSION).toBe('4.14.0')
    expect(uiPackageJson.version).toBe('4.14.0')

    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3205)

    const newV411Keys = [
      'sidebar.searchSessionsPlaceholder',
      'git.worktreeLinked',
      'git.worktreeCurrent',
    ] as const

    for (const [locale, data] of Object.entries(ALL_LOCALES) as Array<[LocaleCode, typeof enLocale]>) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3205)
      expect(keys, `${locale} key set`).toEqual(enKeys)

      for (const key of newV411Keys) {
        const val = flat[key]
        expect(val, `${locale}.${key} non-empty`).toBeTruthy()
        expect(FORBIDDEN_RE.test(val), `${locale}.${key} FORBIDDEN_RE: ${val}`).toBe(false)
        if (LATIN_LOCALES.includes(locale)) {
          expect(CJK_RE.test(val), `${locale}.${key} CJK leak: ${val}`).toBe(false)
        }
      }
    }
  })
})
