// V451-BLACKOUT-FIX-UI Regression Suite (INV-V45-BLACKOUT-01..06).
// Prevents WKWebView 0 FPS occlusion zombie DialogOverlay / AlertDialogOverlay / Tooltip presence deadlocks
// and verifies stale closed-overlay hotkey guard hygiene while preserving active/bare overlay blocking.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { App } from './App'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import { overlayClass } from './components/ui/dialogStyles'
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from './components/ui/alert-dialog'
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from './components/ui/tooltip'
import { ContextRingTrigger } from './components/chat/ContextWindowPopover'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const PRODUCTION_UI_SOURCES = import.meta.glob(
  ['./**/*.{ts,tsx,css}', '!./**/*.test.*', '!./**/*.spec.*', '!./**/__tests__/**'],
  {
    eager: true,
    query: '?raw',
    import: 'default',
  },
) as Record<string, string>

function stripComments(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .replace(/(^|[^:\\])\/\/[^\n]*/g, '$1')
}

let activeRoot: Root | null = null
let activeContainer: HTMLDivElement | null = null

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  const container = document.createElement('div')
  document.body.appendChild(container)
  activeContainer = container
  const root = createRoot(container)
  activeRoot = root
  await act(async () => {
    root.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

async function waitForCondition(predicate: () => boolean, timeoutMs = 3000): Promise<void> {
  const start = Date.now()
  while (Date.now() - start < timeoutMs) {
    if (predicate()) return
    await act(async () => {
      await new Promise((r) => setTimeout(r, 15))
    })
  }
  expect(predicate()).toBe(true)
}

async function rerenderNode(node: ReactNode): Promise<void> {
  if (!activeRoot) throw new Error('mountNode must be called before rerenderNode')
  const r = activeRoot
  await act(async () => {
    r.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
}

async function unmountNode(): Promise<void> {
  if (activeRoot) {
    const r = activeRoot
    activeRoot = null
    await act(async () => {
      r.unmount()
    })
  }
  if (activeContainer) {
    activeContainer.remove()
    activeContainer = null
  }
}

async function bootstrapDemo(selectBound = true): Promise<{ demo: DemoTransport; sessionId: string }> {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  const st = useAppStore.getState()
  const targetSession = selectBound
    ? (st.sessions.find((s) => s.workspace.kind !== 'unbound') ?? st.sessions[0])
    : st.sessions[0]
  if (targetSession && st.activeSessionId !== targetSession.session_id) {
    await act(async () => {
      await useAppStore.getState().selectSession(targetSession.session_id)
    })
  }
  await act(async () => {
    useAppStore.setState({
      activeView: 'chat',
      commandPaletteOpen: false,
      searchModalOpen: false,
      settingsOpen: false,
      sidecarOpen: false,
      sidecarFullWidth: false,
    })
  })
  return { demo, sessionId: useAppStore.getState().activeSessionId ?? '' }
}

interface OcclusionHarness {
  getAnimationEndCount: () => number
  getRafCallCount: () => number
  restore: () => void
}

function installWkWebViewOcclusionStub(): OcclusionHarness {
  let rafCalls = 0
  let animationEndCount = 0
  const origRaf = window.requestAnimationFrame
  const origCancelRaf = window.cancelAnimationFrame
  const origHiddenDesc = Object.getOwnPropertyDescriptor(document, 'hidden')

  window.requestAnimationFrame = () => {
    rafCalls += 1
    return rafCalls
  }
  window.cancelAnimationFrame = () => {}
  Object.defineProperty(document, 'hidden', {
    configurable: true,
    get: () => true,
  })

  const onAnimationEnd = () => {
    animationEndCount += 1
  }
  window.addEventListener('animationend', onAnimationEnd, true)

  return {
    getAnimationEndCount: () => animationEndCount,
    getRafCallCount: () => rafCalls,
    restore: () => {
      window.removeEventListener('animationend', onAnimationEnd, true)
      window.requestAnimationFrame = origRaf
      window.cancelAnimationFrame = origCancelRaf
      if (origHiddenDesc) {
        Object.defineProperty(document, 'hidden', origHiddenDesc)
      } else {
        Reflect.deleteProperty(document, 'hidden')
      }
    },
  }
}

function dispatchModKey(key: string, mac = true): KeyboardEvent {
  const ev = new KeyboardEvent('keydown', {
    key,
    metaKey: mac,
    ctrlKey: !mac,
    bubbles: true,
    cancelable: true,
  })
  window.dispatchEvent(ev)
  return ev
}

function dispatchShiftModKey(key: string, mac = true): KeyboardEvent {
  const ev = new KeyboardEvent('keydown', {
    key,
    shiftKey: true,
    metaKey: mac,
    ctrlKey: !mac,
    bubbles: true,
    cancelable: true,
  })
  window.dispatchEvent(ev)
  return ev
}

describe('V451 WKWebView blackout overlay fix (INV-V45-BLACKOUT-01..06)', () => {
  let restoreOcclusion: (() => void) | null = null
  let consoleErrorSpy: ReturnType<typeof vi.spyOn> | null = null

  beforeEach(() => {
    consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
  })

  afterEach(async () => {
    await unmountNode()
    restoreOcclusion?.()
    restoreOcclusion = null
    // Remove any leftover manually-appended test overlay nodes
    document.querySelectorAll('[data-v451-test-overlay]').forEach((el) => el.remove())
    const actWarnings = (consoleErrorSpy?.mock.calls ?? [])
      .map((args: unknown[]) => args.map(String).join(' '))
      .filter((msg: string) => msg.includes('not wrapped in act'))
    consoleErrorSpy?.mockRestore()
    consoleErrorSpy = null
    expect(actWarnings).toEqual([])
  })

  it('INV-V45-BLACKOUT-01: static gate forbids animate-out/fade-out-0 across all production ui/src/** and all fade/animate tokens in dialogStyles.ts & tooltip.tsx', () => {
    const entries = Object.entries(PRODUCTION_UI_SOURCES)
    expect(entries.length).toBeGreaterThan(50)

    const exitViolations: string[] = []
    for (const [filePath, rawSource] of entries) {
      const code = stripComments(rawSource)
      if (/\banimate-out\b/.test(code) || /\bfade-out-0\b/.test(code)) {
        exitViolations.push(filePath)
      }
    }
    expect(exitViolations).toEqual([])

    const dialogStylesSource = PRODUCTION_UI_SOURCES['./components/ui/dialogStyles.ts']
    const tooltipSource = PRODUCTION_UI_SOURCES['./components/ui/tooltip.tsx']
    expect(dialogStylesSource).toBeDefined()
    expect(tooltipSource).toBeDefined()

    for (const [name, source] of [
      ['dialogStyles.ts', dialogStylesSource],
      ['tooltip.tsx', tooltipSource],
    ] as const) {
      for (const forbidden of ['animate-in', 'fade-in-0', 'animate-out', 'fade-out-0']) {
        expect(source, `${name} must not contain ${forbidden}`).not.toContain(forbidden)
      }
    }

    expect(overlayClass).toBe('fixed inset-0 z-[15] bg-scrim')
  })

  it('INV-V45-BLACKOUT-02: CommandPalette closes with synchronous DialogOverlay unmount under NO-OP rAF + document.hidden + 0 animationend and immediately allows ⌘N', async () => {
    await bootstrapDemo(true)
    const occlusion = installWkWebViewOcclusionStub()
    restoreOcclusion = occlusion.restore

    await mountNode(<App autoBootstrap={false} macOverride={true} />)
    const initialSessionId = useAppStore.getState().activeSessionId
    const initialSessionCount = useAppStore.getState().sessions.length

    // Open CommandPalette via ⌘K
    await act(async () => {
      dispatchModKey('k', true)
    })
    expect(useAppStore.getState().commandPaletteOpen).toBe(true)
    const overlay = document.querySelector('[data-slot="dialog-overlay"]')
    expect(overlay).not.toBeNull()
    expect(overlay?.className).toBe('fixed inset-0 z-[15] bg-scrim')

    // Select Workspace Sets action (closes CommandPalette and navigates to projects)
    const wsItem = document.querySelector<HTMLElement>('[data-cmd-workspace-sets]')
    expect(wsItem).not.toBeNull()
    await act(async () => {
      wsItem?.click()
    })

    // Under 0 FPS occlusion (NO-OP rAF, document.hidden=true, 0 animationend), overlay MUST unmount immediately
    expect(document.hidden).toBe(true)
    expect(occlusion.getAnimationEndCount()).toBe(0)
    expect(useAppStore.getState().commandPaletteOpen).toBe(false)
    expect(useAppStore.getState().activeView).toBe('projects')
    expect(document.querySelector('[data-slot="dialog-overlay"]')).toBeNull()
    expect(document.querySelector('[data-slot="dialog-content"]')).toBeNull()

    // Dispatching ⌘N immediately creates a new session
    await act(async () => {
      dispatchModKey('n', true)
    })
    expect(useAppStore.getState().sessions.length).toBeGreaterThan(initialSessionCount)
    expect(useAppStore.getState().activeSessionId).not.toBe(initialSessionId)
    expect(occlusion.getAnimationEndCount()).toBe(0)
  })

  it('INV-V45-BLACKOUT-03: AlertDialog overlay unmounts synchronously under NO-OP rAF + document.hidden + 0 animationend', async () => {
    const occlusion = installWkWebViewOcclusionStub()
    restoreOcclusion = occlusion.restore

    const renderAlert = (open: boolean) => (
      <AlertDialog open={open}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Confirm action</AlertDialogTitle>
            <AlertDialogDescription>Overlay must unmount without animationend.</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    )

    await mountNode(renderAlert(true))
    const overlay = document.querySelector('[data-slot="alert-dialog-overlay"]')
    expect(overlay).not.toBeNull()
    expect(overlay?.className).toBe('fixed inset-0 z-[15] bg-scrim')

    await rerenderNode(renderAlert(false))

    expect(document.hidden).toBe(true)
    expect(occlusion.getAnimationEndCount()).toBe(0)
    expect(document.querySelector('[data-slot="alert-dialog-overlay"]')).toBeNull()
    expect(document.querySelector('[data-slot="alert-dialog-content"]')).toBeNull()
  })

  it('INV-V45-BLACKOUT-04: App.tsx ⌘N and ⇧⌘F ignore stale data-state="closed" overlays while still blocking open and bare overlays', async () => {
    await bootstrapDemo(true)
    const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)

    const focusIdeTree = async (): Promise<void> => {
      await act(async () => {
        const bound = useAppStore.getState().sessions.find((s) => s.workspace.kind !== 'unbound')
        if (bound && useAppStore.getState().activeSessionId !== bound.session_id) {
          await useAppStore.getState().selectSession(bound.session_id)
        }
        useAppStore.getState().openWorkbenchTab('ide')
        useAppStore.getState().setIdeTreeCollapsed(false)
        useAppStore.getState().setIdeSidebarTab('files')
        useAppStore.setState({ searchModalOpen: false })
      })
      await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)
      const treeEl = el.querySelector<HTMLElement>('[data-slot="ide-file-tree"]')
      expect(treeEl).not.toBeNull()
      await act(async () => {
        treeEl?.focus()
      })
      expect(document.activeElement?.closest('[data-hex-ide-workbench="true"]')).not.toBeNull()
    }

    for (const slot of ['dialog-overlay', 'alert-dialog-overlay'] as const) {
      // 1. Stale closed overlay must NOT block ⌘N or ⇧⌘F IDE workspace search routing
      const stale = document.createElement('div')
      stale.setAttribute('data-v451-test-overlay', 'true')
      stale.setAttribute('data-slot', slot)
      stale.setAttribute('data-state', 'closed')
      document.body.appendChild(stale)

      const beforeCount = useAppStore.getState().sessions.length
      await act(async () => {
        dispatchModKey('n', true)
      })
      expect(useAppStore.getState().sessions.length, `Stale closed ${slot} must not block ⌘N`).toBe(beforeCount + 1)

      await focusIdeTree()
      const beforeSearchNonce = useAppStore.getState().ideSearchFocusNonce
      await act(async () => {
        dispatchShiftModKey('f', true)
      })
      expect(useAppStore.getState().ideSearchFocusNonce, `Stale closed ${slot} must not block ⇧⌘F IDE search`).toBe(
        beforeSearchNonce + 1,
      )
      expect(useAppStore.getState().ideSidebarTab).toBe('search')
      expect(useAppStore.getState().searchModalOpen).toBe(false)
      stale.remove()

      // 2. Active open overlay (data-state="open") MUST block ⌘N and treat ⇧⌘F as hasGlobalModal === true
      const openOverlay = document.createElement('div')
      openOverlay.setAttribute('data-v451-test-overlay', 'true')
      openOverlay.setAttribute('data-slot', slot)
      openOverlay.setAttribute('data-state', 'open')
      document.body.appendChild(openOverlay)

      const countBeforeOpen = useAppStore.getState().sessions.length
      await act(async () => {
        dispatchModKey('n', true)
      })
      expect(useAppStore.getState().sessions.length, `Open ${slot} must block ⌘N`).toBe(countBeforeOpen)

      await focusIdeTree()
      const searchNonceBeforeOpen = useAppStore.getState().ideSearchFocusNonce
      await act(async () => {
        dispatchShiftModKey('f', true)
      })
      expect(useAppStore.getState().ideSearchFocusNonce, `Open ${slot} must treat ⇧⌘F as global modal`).toBe(
        searchNonceBeforeOpen,
      )
      expect(useAppStore.getState().searchModalOpen).toBe(true)
      openOverlay.remove()
      await act(async () => {
        useAppStore.setState({ searchModalOpen: false })
      })

      // 3. Bare overlay (no data-state, preserving d84FinalPolish.test.tsx:745) MUST still block ⌘N and ⇧⌘F IDE search
      const bareOverlay = document.createElement('div')
      bareOverlay.setAttribute('data-v451-test-overlay', 'true')
      bareOverlay.setAttribute('data-slot', slot)
      document.body.appendChild(bareOverlay)

      const countBeforeBare = useAppStore.getState().sessions.length
      await act(async () => {
        dispatchModKey('n', true)
      })
      expect(useAppStore.getState().sessions.length, `Bare ${slot} must block ⌘N`).toBe(countBeforeBare)

      await focusIdeTree()
      const searchNonceBeforeBare = useAppStore.getState().ideSearchFocusNonce
      await act(async () => {
        dispatchShiftModKey('f', true)
      })
      expect(useAppStore.getState().ideSearchFocusNonce, `Bare ${slot} must treat ⇧⌘F as global modal`).toBe(
        searchNonceBeforeBare,
      )
      expect(useAppStore.getState().searchModalOpen).toBe(true)
      bareOverlay.remove()
      await act(async () => {
        useAppStore.setState({ searchModalOpen: false })
      })
    }
  })

  it('INV-V45-BLACKOUT-05: ContextWindowPopover ⇧⌘K ignores stale data-state="closed" overlays while still blocking open and bare overlays', async () => {
    const { sessionId } = await bootstrapDemo(true)
    const mac = /Mac|iPhone|iPad/.test(navigator.userAgent)
    const fireContextShortcut = () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', {
          key: 'K',
          code: 'KeyK',
          shiftKey: true,
          metaKey: mac,
          ctrlKey: !mac,
          bubbles: true,
          cancelable: true,
        }),
      )
    }

    await mountNode(
      <ContextRingTrigger
        sessionId={sessionId}
        usage={{ used_tokens: 50_000, window_tokens: 200_000 }}
        onCompact={async () => true}
      />,
    )

    for (const slot of ['dialog-overlay', 'alert-dialog-overlay'] as const) {
      // 1. Stale closed overlay must NOT block ⇧⌘K
      const stale = document.createElement('div')
      stale.setAttribute('data-v451-test-overlay', 'true')
      stale.setAttribute('data-slot', slot)
      stale.setAttribute('data-state', 'closed')
      document.body.appendChild(stale)

      await act(async () => {
        fireContextShortcut()
      })
      expect(
        document.querySelector('[data-slot="context-window-popover"]'),
        `Stale closed ${slot} must not block ⇧⌘K`,
      ).not.toBeNull()

      // Toggle closed
      await act(async () => {
        fireContextShortcut()
      })
      expect(document.querySelector('[data-slot="context-window-popover"]')).toBeNull()
      stale.remove()

      // 2. Open overlay (data-state="open") MUST block ⇧⌘K
      const openOverlay = document.createElement('div')
      openOverlay.setAttribute('data-v451-test-overlay', 'true')
      openOverlay.setAttribute('data-slot', slot)
      openOverlay.setAttribute('data-state', 'open')
      document.body.appendChild(openOverlay)

      await act(async () => {
        fireContextShortcut()
      })
      expect(document.querySelector('[data-slot="context-window-popover"]'), `Open ${slot} must block ⇧⌘K`).toBeNull()
      openOverlay.remove()

      // 3. Bare overlay (no data-state, preserving v38SessionEpoch.test.tsx:962) MUST block ⇧⌘K
      const bareOverlay = document.createElement('div')
      bareOverlay.setAttribute('data-v451-test-overlay', 'true')
      bareOverlay.setAttribute('data-slot', slot)
      document.body.appendChild(bareOverlay)

      await act(async () => {
        fireContextShortcut()
      })
      expect(document.querySelector('[data-slot="context-window-popover"]'), `Bare ${slot} must block ⇧⌘K`).toBeNull()
      bareOverlay.remove()
    }
  })

  it('INV-V45-BLACKOUT-06: Tooltip closes cleanly without stuck closed presence node under NO-OP rAF + document.hidden + 0 animationend', async () => {
    const occlusion = installWkWebViewOcclusionStub()
    restoreOcclusion = occlusion.restore

    const renderTip = (open: boolean) => (
      <Tooltip open={open}>
        <TooltipTrigger asChild>
          <button type="button">Hover target</button>
        </TooltipTrigger>
        <TooltipContent>Tooltip content text</TooltipContent>
      </Tooltip>
    )

    await mountNode(renderTip(true))
    const tip = document.querySelector('[data-slot="tooltip-content"]')
    expect(tip).not.toBeNull()
    for (const forbidden of ['animate-in', 'fade-in-0', 'animate-out', 'fade-out-0']) {
      expect(tip?.className).not.toContain(forbidden)
    }

    await rerenderNode(renderTip(false))

    expect(document.hidden).toBe(true)
    expect(occlusion.getAnimationEndCount()).toBe(0)
    expect(document.querySelector('[data-slot="tooltip-content"]')).toBeNull()
  })
})
