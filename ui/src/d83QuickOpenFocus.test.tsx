// D83-UI P1-2 Regression Test Suite (INV-D83-05 · Deterministic ⌘P Quick Open Focus · 0 skip/only · 0 act warnings).
// Covers:
// 1. First-open IDE (React.lazy Suspense async load of Cm6CodeSurface + delayed onViewReady) -> ⌘P -> Enter -> ⇧⌘F.
// 2. Already-open IDE file switch -> ⌘P -> Enter -> ⇧⌘F, DialogContent FocusScope release ordering, and Esc cancel restoration.
// 3. Markdown preview mode (.md, isMarkdownPreview === true) -> ⌘P -> Enter -> ⇧⌘F.
// 4. Read-only / truncated / non-editable placeholder focus -> ⌘P -> Enter -> ⇧⌘F.
// 5. Stale pendingFocusTarget cancellation on tree/tab switch and IDE panel hide/workbench switch (no cross-file or chat focus steal).
// 6. Cm6CodeSurface onViewReadyRef stability guard (inline callback changes never recreate EditorView).
import { act, createRef, forwardRef, useEffect, useRef, useState, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { WorkspaceScope, WorkspaceScopeId } from '@hexagon/protocol-ts'

// Controllable Suspense gate wrapping the REAL Cm6CodeSurface to deterministically exercise
// first-open React.lazy async loading + delayed EditorView onViewReady without mocking CM6 itself.
let pendingLazyGate: Promise<void> | null = null
let resolveLazyGate: (() => void) | null = null
let viewReadyCallCount = 0

function armLazySuspension(): void {
  pendingLazyGate = new Promise<void>((resolve) => {
    resolveLazyGate = () => {
      pendingLazyGate = null
      resolveLazyGate = null
      resolve()
    }
  })
}

function releaseLazySuspension(): void {
  resolveLazyGate?.()
}

vi.mock('./components/views/ide/Cm6CodeSurface', async () => {
  const actual = await vi.importActual<typeof import('./components/views/ide/Cm6CodeSurface')>(
    './components/views/ide/Cm6CodeSurface',
  )
  const RealCm6CodeSurface = actual.Cm6CodeSurface
  const GatedCm6CodeSurface = forwardRef<
    import('./components/views/ide/Cm6CodeSurface').Cm6SurfaceHandle,
    import('./components/views/ide/Cm6CodeSurface').Cm6CodeSurfaceProps
  >(function GatedCm6CodeSurface(props, ref) {
    if (pendingLazyGate) {
      throw pendingLazyGate
    }
    const { onViewReady, ...rest } = props
    const wrappedOnViewReady = (stateKey: string) => {
      viewReadyCallCount += 1
      onViewReady?.(stateKey)
    }
    return <RealCm6CodeSurface ref={ref} {...rest} onViewReady={wrappedOnViewReady} />
  })
  return {
    ...actual,
    Cm6CodeSurface: GatedCm6CodeSurface,
    default: GatedCm6CodeSurface,
  }
})

import i18n from './i18n'
import { useAppStore } from './store'
import { bindingFor, isComposingEvent, isMac, matches } from './keymap'
import { DemoTransport } from './transport/demoTransport'
import { TooltipProvider } from './components/ui/tooltip'
import { QuickOpenModal } from './components/shell/QuickOpenModal'
import IdeEditorPane from './components/views/IdeEditorPane'
import Cm6CodeSurface, { type Cm6SurfaceHandle } from './components/views/ide/Cm6CodeSurface'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let activeRoot: Root | null = null
let activeContainer: HTMLDivElement | null = null
let activeGlobalSearchCleanup: (() => void) | null = null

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

/**
 * Mirrors App.tsx bubble-phase global `searchHistory` (⇧⌘F) listener so every test verifies
 * real capture-vs-bubble arbitration between IdeEditorPane and global chat search.
 */
function attachAppGlobalSearchListener(): () => void {
  const onKeyDown = (e: KeyboardEvent) => {
    if (isComposingEvent(e) || e.defaultPrevented) return
    if (matches(e, bindingFor('searchHistory'), isMac)) {
      e.preventDefault()
      const cur = useAppStore.getState().searchModalOpen
      useAppStore.getState().setSearchModalOpen(!cur)
    }
  }
  window.addEventListener('keydown', onKeyDown)
  const cleanup = () => window.removeEventListener('keydown', onKeyDown)
  activeGlobalSearchCleanup = cleanup
  return cleanup
}

async function waitForCondition(predicate: () => boolean, timeoutMs = 2500): Promise<void> {
  const start = Date.now()
  while (Date.now() - start < timeoutMs) {
    if (predicate()) return
    await act(async () => {
      await new Promise((r) => setTimeout(r, 15))
    })
  }
  expect(predicate()).toBe(true)
}

async function flushFocusSettling(): Promise<void> {
  await act(async () => {
    await new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r())))
    await new Promise<void>((r) => setTimeout(r, 30))
    await new Promise<void>((r) => requestAnimationFrame(() => r()))
  })
}

function dispatchShortcut(key: string, opts: { shiftKey?: boolean } = {}): void {
  window.dispatchEvent(
    new KeyboardEvent('keydown', {
      key,
      shiftKey: Boolean(opts.shiftKey),
      metaKey: isMac,
      ctrlKey: !isMac,
      bubbles: true,
      cancelable: true,
    }),
  )
}

function setInputValue(el: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
  el.dispatchEvent(new Event('change', { bubbles: true }))
}

async function bootstrapDemo(): Promise<{
  demo: DemoTransport
  sessionId: string
  scopeId: WorkspaceScopeId
  workspace: Extract<WorkspaceScope, { kind: 'git_repo' }>
}> {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  const st = useAppStore.getState()
  const gitSess = st.sessions.find((s) => s.workspace.kind === 'git_repo') ?? st.sessions[0]
  if (gitSess && st.activeSessionId !== gitSess.session_id) {
    await act(async () => {
      await useAppStore.getState().selectSession(gitSess.session_id)
    })
  }
  const next = useAppStore.getState()
  const sessionId = next.activeSessionId!
  const ws =
    next.snapshots[sessionId]?.summary.workspace ??
    next.sessions.find((s) => s.session_id === sessionId)?.workspace
  if (!ws || ws.kind !== 'git_repo') {
    throw new Error('Expected demo session bound to a git_repo workspace')
  }
  await act(async () => {
    useAppStore.setState({
      searchModalOpen: false,
      commandPaletteOpen: false,
      settingsOpen: false,
      ideOpenTabs: [],
      ideActivePath: null,
      ideDiffMode: false,
    })
  })
  return { demo, sessionId, scopeId: ws.scope_id, workspace: ws }
}

beforeEach(async () => {
  pendingLazyGate = null
  resolveLazyGate = null
  viewReadyCallCount = 0
  localStorage.clear()
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  releaseLazySuspension()
  activeGlobalSearchCleanup?.()
  activeGlobalSearchCleanup = null
  await unmountNode()
  await useAppStore.getState().unsubscribeWorkspaceDiagnostics()
})

describe('INV-D83-05: ⌘P Quick Open deterministic focus & ⇧⌘F IDE Workspace Search routing', () => {
  it('1. First-open IDE (React.lazy async load + delayed onViewReady): ⌘P -> Enter -> ⇧⌘F focuses CM6 and routes to IDE Workspace Search', async () => {
    const { demo } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/first-open.ts', 'export const firstOpen = true\n')
    localStorage.setItem('hexagon.ide.treeCollapsed', 'true')
    attachAppGlobalSearchListener()

    const outsideBtn = document.createElement('button')
    outsideBtn.textContent = 'chat-composer-outside'
    document.body.appendChild(outsideBtn)

    try {
      const el = await mountNode(<IdeEditorPane />)
      outsideBtn.focus()
      expect(document.activeElement).toBe(outsideBtn)

      // Arm React.lazy Suspense boundary before selecting the first file.
      armLazySuspension()

      await act(async () => {
        dispatchShortcut('p')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-input]') !== null)
      const input = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
      await act(async () => {
        setInputValue(input, 'first-open.ts')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="src/first-open.ts"]') !== null)

      await act(async () => {
        input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      })
      await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
      // Still suspended in React.lazy fallback; even if focus sits on a button inside the IDE workbench
      // (N3: not yet in the expected CM6 surface), pendingFocusTarget MUST stay armed across frames & Radix macrotask!
      expect(el.querySelector('[data-ide-surface-mode="loading"]')).not.toBeNull()
      const ideToggleBtn = el.querySelector<HTMLButtonElement>('[data-ide-toggle-tree-btn]')!
      ideToggleBtn.focus()
      expect(document.activeElement).toBe(ideToggleBtn)
      await flushFocusSettling()
      expect(document.activeElement).toBe(ideToggleBtn)

      // Now resolve lazy chunk -> real Cm6CodeSurface mounts and fires onViewReady.
      await act(async () => {
        releaseLazySuspension()
      })
      await waitForCondition(() => el.querySelector('.cm-content') !== null)
      await flushFocusSettling()

      expect(viewReadyCallCount).toBeGreaterThanOrEqual(1)
      expect(useAppStore.getState().ideActivePath).toBe('src/first-open.ts')
      expect(document.activeElement).not.toBe(outsideBtn)
      expect(document.activeElement).not.toBe(ideToggleBtn)
      expect(document.activeElement?.closest('[data-hex-ide-workbench="true"]')).not.toBeNull()
      expect(el.querySelector('.cm-editor')?.contains(document.activeElement)).toBe(true)

      // Immediate ⇧⌘F MUST route to IDE Workspace Search, NOT global chat search!
      await act(async () => {
        dispatchShortcut('f', { shiftKey: true })
      })
      await waitForCondition(() => el.querySelector('[data-slot="workspace-search-pane"]') !== null)
      expect(el.querySelector('[data-ide-sidebar-tab="search"]')?.getAttribute('aria-selected')).toBe('true')
      expect(useAppStore.getState().searchModalOpen).toBe(false)
    } finally {
      outsideBtn.remove()
    }
  })

  it('2. Already-open IDE file switch (⌘P -> Enter -> ⇧⌘F), FocusScope release before onFileOpened, and Esc cancel restoration', async () => {
    const { demo, sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/alpha.ts', 'export const alpha = 1\n')
    demo.upsertDemoWorkspaceFileForTest('src/beta.ts', 'export const beta = 2\n')
    attachAppGlobalSearchListener()

    const outsideBtn = document.createElement('button')
    outsideBtn.textContent = 'outside-chat'
    document.body.appendChild(outsideBtn)

    try {
      // 2A. Direct QuickOpenModal contract check: onFileOpened is NEVER called synchronously while DialogContent is mounted;
      // it fires strictly after DialogContent unmounts & releases FocusScope, and never bounces focus back to outsideBtn.
      let dialogMountedWhenCallbackRan: boolean | null = null
      const onFileOpenedSpy = vi.fn((_path: string) => {
        dialogMountedWhenCallbackRan = Boolean(document.body.querySelector('[data-slot="quick-open-modal"]'))
      })
      function ControlledQuickOpenHarness({
        onFileOpened,
      }: {
        onFileOpened: (relPath: string) => void
      }) {
        const [open, setOpen] = useState(true)
        return (
          <QuickOpenModal
            open={open}
            onOpenChange={setOpen}
            sessionId={sessionId}
            scopeId={scopeId}
            onFileOpened={onFileOpened}
          />
        )
      }

      outsideBtn.focus()
      await mountNode(<ControlledQuickOpenHarness onFileOpened={onFileOpenedSpy} />)
      const qInput = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
      await act(async () => {
        setInputValue(qInput, 'beta.ts')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="src/beta.ts"]') !== null)

      await act(async () => {
        qInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      })
      await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
      await flushFocusSettling()

      expect(onFileOpenedSpy).toHaveBeenCalledTimes(1)
      expect(onFileOpenedSpy).toHaveBeenCalledWith('src/beta.ts')
      expect(dialogMountedWhenCallbackRan).toBe(false)
      expect(document.activeElement).not.toBe(outsideBtn)

      // 2B (N2): Test Esc cancel directly against real QuickOpenModal — never calls onFileOpened,
      // and does not pollute a subsequent file selection on the same QuickOpenModal instance.
      await unmountNode()
      const escThenSelectSpy = vi.fn()
      let setModalOpenRef: ((open: boolean) => void) | null = null
      function ReusableQuickOpenHarness({ onFileOpened }: { onFileOpened: (relPath: string) => void }) {
        const [open, setOpen] = useState(true)
        useEffect(() => {
          setModalOpenRef = setOpen
          return () => {
            setModalOpenRef = null
          }
        }, [])
        return (
          <QuickOpenModal
            open={open}
            onOpenChange={setOpen}
            sessionId={sessionId}
            scopeId={scopeId}
            onFileOpened={onFileOpened}
          />
        )
      }
      await mountNode(<ReusableQuickOpenHarness onFileOpened={escThenSelectSpy} />)
      await waitForCondition(() => document.body.querySelector('[data-quick-open-input]') !== null)
      const escQuickInput = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
      await act(async () => {
        escQuickInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      })
      await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
      await flushFocusSettling()
      expect(escThenSelectSpy).not.toHaveBeenCalled()

      // Reopen the SAME QuickOpenModal instance and verify rejection recovery (N1) + clean subsequent select.
      await act(async () => {
        useAppStore.getState().setIdeDiffMode(true)
        setModalOpenRef?.(true)
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-input]') !== null)
      const reopenInput = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
      await act(async () => {
        setInputValue(reopenInput, 'alpha.ts')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="src/alpha.ts"]') !== null)

      const origOpen = useAppStore.getState().openWorkspaceFile
      await act(async () => {
        useAppStore.setState({
          openWorkspaceFile: () => Promise.reject(new Error('network_failure')),
        })
      })
      await act(async () => {
        reopenInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      })
      await flushFocusSettling()
      await act(async () => {
        useAppStore.setState({ openWorkspaceFile: origOpen })
      })
      expect(document.body.querySelector('[data-slot="quick-open-modal"]')).not.toBeNull()
      expect(useAppStore.getState().ideDiffMode).toBe(true)
      expect(escThenSelectSpy).not.toHaveBeenCalled()

      // Now select succeeds cleanly on the same QuickOpenModal instance.
      await act(async () => {
        reopenInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      })
      await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
      await flushFocusSettling()
      expect(escThenSelectSpy).toHaveBeenCalledTimes(1)
      expect(escThenSelectSpy).toHaveBeenCalledWith('src/alpha.ts')

      // 2C (B1): Same <IdeEditorPane /> instance across 3 consecutive ⌘P -> Enter -> ⇧⌘F cycles:
      //   Cycle 1: first open src/alpha.ts
      //   Cycle 2: switch to src/beta.ts
      //   Cycle 3: move focus outside, re-open ⌘P and re-select already-open src/beta.ts
      await unmountNode()
      await act(async () => {
        useAppStore.setState({ ideOpenTabs: [], ideActivePath: null, ideDiffMode: false, searchModalOpen: false })
      })
      const el = await mountNode(<IdeEditorPane />)
      await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)

      const runQuickOpenCycle = async (query: string, expectedPath: string) => {
        // Switch sidebar back to Files and move focus outside IDE before each ⌘P cycle.
        const filesTab = el.querySelector<HTMLButtonElement>('[data-ide-sidebar-tab="files"]')
        if (filesTab) {
          await act(async () => {
            filesTab.click()
          })
        }
        outsideBtn.focus()
        expect(document.activeElement).toBe(outsideBtn)

        await act(async () => {
          dispatchShortcut('p')
        })
        await waitForCondition(() => document.body.querySelector('[data-quick-open-input]') !== null)
        const modalInput = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
        await act(async () => {
          setInputValue(modalInput, query)
        })
        await waitForCondition(() => document.body.querySelector(`[data-quick-open-hit="${expectedPath}"]`) !== null)

        await act(async () => {
          modalInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
        })
        await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
        await waitForCondition(() => el.querySelector('.cm-content') !== null)
        await flushFocusSettling()

        expect(useAppStore.getState().ideActivePath).toBe(expectedPath)
        expect(document.activeElement).not.toBe(outsideBtn)
        expect(document.activeElement?.closest('[data-hex-ide-workbench="true"]')).not.toBeNull()
        expect(el.querySelector('.cm-editor')?.contains(document.activeElement)).toBe(true)

        await act(async () => {
          dispatchShortcut('f', { shiftKey: true })
        })
        await waitForCondition(() => el.querySelector('[data-slot="workspace-search-pane"]') !== null)
        expect(el.querySelector('[data-ide-sidebar-tab="search"]')?.getAttribute('aria-selected')).toBe('true')
        expect(useAppStore.getState().searchModalOpen).toBe(false)
      }

      await runQuickOpenCycle('alpha.ts', 'src/alpha.ts')
      await runQuickOpenCycle('beta.ts', 'src/beta.ts')
      await runQuickOpenCycle('beta.ts', 'src/beta.ts')
    } finally {
      outsideBtn.remove()
    }
  })

  it('3. Markdown preview mode (.md, isMarkdownPreview === true): ⌘P -> Enter focuses markdown preview and ⇧⌘F routes to IDE Workspace Search', async () => {
    const { demo } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('docs/guide.md', '# Guide\n\nDeterministic focus in Markdown preview.\n')
    attachAppGlobalSearchListener()

    const outsideBtn = document.createElement('button')
    outsideBtn.textContent = 'outside-composer'
    document.body.appendChild(outsideBtn)

    try {
      const el = await mountNode(<IdeEditorPane />)
      await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)

      outsideBtn.focus()
      expect(document.activeElement).toBe(outsideBtn)

      await act(async () => {
        dispatchShortcut('p')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-input]') !== null)
      const input = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
      await act(async () => {
        setInputValue(input, 'guide.md')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="docs/guide.md"]') !== null)

      await act(async () => {
        input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      })
      await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
      await waitForCondition(() => el.querySelector('[data-slot="ide-markdown-preview"]') !== null)
      await flushFocusSettling()

      const previewEl = el.querySelector<HTMLDivElement>('[data-slot="ide-markdown-preview"]')!
      expect(document.activeElement).toBe(previewEl)
      expect(document.activeElement?.closest('[data-hex-ide-workbench="true"]')).not.toBeNull()
      expect(document.activeElement).not.toBe(outsideBtn)

      await act(async () => {
        dispatchShortcut('f', { shiftKey: true })
      })
      await waitForCondition(() => el.querySelector('[data-slot="workspace-search-pane"]') !== null)
      expect(el.querySelector('[data-ide-sidebar-tab="search"]')?.getAttribute('aria-selected')).toBe('true')
      expect(useAppStore.getState().searchModalOpen).toBe(false)
    } finally {
      outsideBtn.remove()
    }
  })

  it('4. Binary / read-only / non-editable placeholder focus: ⌘P -> Enter focuses placeholder inside IDE workbench and ⇧⌘F routes to IDE Workspace Search', async () => {
    const { demo } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('assets/archive.bin', 'BINARY_PREVIEW_PLACEHOLDER')
    attachAppGlobalSearchListener()

    // Intercept read_workspace_file so archive.bin opens in read-only/truncated non-editable mode.
    const origOpen = useAppStore.getState().openWorkspaceFile
    const openSpy = vi
      .spyOn(useAppStore.getState(), 'openWorkspaceFile')
      .mockImplementation(async (sid, scId, relPath, line) => {
        if (relPath === 'assets/archive.bin') {
          useAppStore.setState((s) => ({
            ideLoadingPath: null,
            ideOpenTabs: s.ideOpenTabs.includes(relPath) ? s.ideOpenTabs : [...s.ideOpenTabs, relPath],
            ideActivePath: relPath,
            ideContentByPath: { ...s.ideContentByPath, [relPath]: '' },
            ideTruncatedByPath: { ...s.ideTruncatedByPath, [relPath]: true },
            ideFileErrorByPath: { ...s.ideFileErrorByPath, [relPath]: 'Binary file preview unavailable' },
          }))
          useAppStore.getState().openWorkbenchTab('ide')
          return true
        }
        return origOpen(sid, scId, relPath, line)
      })

    const outsideBtn = document.createElement('button')
    outsideBtn.textContent = 'outside-composer'
    document.body.appendChild(outsideBtn)

    try {
      const el = await mountNode(<IdeEditorPane />)
      await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)

      outsideBtn.focus()
      await act(async () => {
        dispatchShortcut('p')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-input]') !== null)
      const input = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
      await act(async () => {
        setInputValue(input, 'archive.bin')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="assets/archive.bin"]') !== null)

      await act(async () => {
        input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      })
      await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
      await flushFocusSettling()

      const placeholderEl = el.querySelector<HTMLDivElement>('[data-slot="ide-editor-surface-shell"]')!
      expect(placeholderEl).not.toBeNull()
      expect(document.activeElement).toBe(placeholderEl)
      expect(document.activeElement?.closest('[data-hex-ide-workbench="true"]')).not.toBeNull()
      expect(document.activeElement).not.toBe(outsideBtn)

      await act(async () => {
        dispatchShortcut('f', { shiftKey: true })
      })
      await waitForCondition(() => el.querySelector('[data-slot="workspace-search-pane"]') !== null)
      expect(el.querySelector('[data-ide-sidebar-tab="search"]')?.getAttribute('aria-selected')).toBe('true')
      expect(useAppStore.getState().searchModalOpen).toBe(false)
    } finally {
      openSpy.mockRestore()
      outsideBtn.remove()
    }
  })

  it('5. Stale pendingFocusTarget cancellation: switching file via tree/tab or hiding IDE panel prevents late onViewReady from stealing focus', async () => {
    const { demo } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/pending-a.ts', 'export const a = 1\n')
    demo.upsertDemoWorkspaceFileForTest('src/other-b.ts', 'export const b = 2\n')

    const outsideBtn = document.createElement('button')
    outsideBtn.textContent = 'chat-input-outside'
    document.body.appendChild(outsideBtn)

    try {
      const el = await mountNode(<IdeEditorPane />)
      await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)

      // 5A: User opens pending-a.ts via ⌘P while lazy CM6 is suspended, then explicitly switches to other-b.ts
      // and returns focus to chat composer before lazy CM6 finishes loading -> NO cross-file focus steal!
      armLazySuspension()
      await act(async () => {
        dispatchShortcut('p')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-input]') !== null)
      const inputA = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
      await act(async () => {
        setInputValue(inputA, 'pending-a.ts')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="src/pending-a.ts"]') !== null)
      await act(async () => {
        inputA.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      })
      await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
      expect(el.querySelector('[data-ide-surface-mode="loading"]')).not.toBeNull()

      // User explicitly clicks another file in the file tree (or switches tab) and focuses outside composer.
      await act(async () => {
        useAppStore.getState().setIdeActivePath('src/other-b.ts')
        outsideBtn.focus()
      })
      expect(document.activeElement).toBe(outsideBtn)

      // Late lazy CM6 resolution fires onViewReady -> MUST NOT steal focus from outsideBtn!
      await act(async () => {
        releaseLazySuspension()
      })
      await waitForCondition(() => el.querySelector('.cm-content') !== null)
      await flushFocusSettling()
      expect(document.activeElement).toBe(outsideBtn)

      // 5B: User opens pending-a.ts via ⌘P while lazy load is suspended, then closes/hides IDE panel (sidecarOpen = false)
      // and focuses chat composer -> late onViewReady MUST NOT steal focus back from chat!
      await unmountNode()
      await act(async () => {
        useAppStore.setState({ ideActivePath: null, ideOpenTabs: [] })
      })
      const el2 = await mountNode(<IdeEditorPane />)
      await waitForCondition(() => el2.querySelector('[data-slot="ide-file-tree"]') !== null)

      armLazySuspension()
      await act(async () => {
        dispatchShortcut('p')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-input]') !== null)
      const inputB = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
      await act(async () => {
        setInputValue(inputB, 'pending-a.ts')
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="src/pending-a.ts"]') !== null)
      await act(async () => {
        inputB.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      })
      await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
      expect(el2.querySelector('[data-ide-surface-mode="loading"]')).not.toBeNull()

      // Hide/close IDE panel and move focus to chat composer before lazy CM6 finishes loading.
      await act(async () => {
        useAppStore.getState().setSidecarOpen(false)
        outsideBtn.focus()
      })
      expect(document.activeElement).toBe(outsideBtn)

      await act(async () => {
        releaseLazySuspension()
      })
      await waitForCondition(() => el2.querySelector('.cm-content') !== null)
      await flushFocusSettling()
      expect(document.activeElement).toBe(outsideBtn)

      // 5C (B2): External focusin cancellation while LazyCm6CodeSurface is pending with ideActivePath
      // AND sidecarOpen completely unchanged -> late onViewReady MUST NOT steal focus from external input!
      await unmountNode()
      await act(async () => {
        useAppStore.setState({ ideActivePath: null, ideOpenTabs: [], sidecarOpen: true })
      })
      const el3 = await mountNode(<IdeEditorPane />)
      await waitForCondition(() => el3.querySelector('[data-slot="ide-file-tree"]') !== null)

      const externalInput = document.createElement('input')
      externalInput.setAttribute('data-test-external-composer', 'true')
      document.body.appendChild(externalInput)
      try {
        armLazySuspension()
        await act(async () => {
          dispatchShortcut('p')
        })
        await waitForCondition(() => document.body.querySelector('[data-quick-open-input]') !== null)
        const inputC = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
        await act(async () => {
          setInputValue(inputC, 'pending-a.ts')
        })
        await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="src/pending-a.ts"]') !== null)
        await act(async () => {
          inputC.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
        })
        await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
        expect(el3.querySelector('[data-ide-surface-mode="loading"]')).not.toBeNull()

        const pathBefore = useAppStore.getState().ideActivePath
        const sidecarBefore = useAppStore.getState().sidecarOpen
        // User clicks/tabs into external composer input while ideActivePath & sidecarOpen stay unchanged.
        await act(async () => {
          externalInput.focus()
        })
        expect(document.activeElement).toBe(externalInput)
        expect(useAppStore.getState().ideActivePath).toBe(pathBefore)
        expect(useAppStore.getState().sidecarOpen).toBe(sidecarBefore)

        // Release lazy gate -> late onViewReady MUST NOT steal focus from externalInput!
        await act(async () => {
          releaseLazySuspension()
        })
        await waitForCondition(() => el3.querySelector('.cm-content') !== null)
        await flushFocusSettling()
        expect(document.activeElement).toBe(externalInput)
      } finally {
        externalInput.remove()
      }
    } finally {
      outsideBtn.remove()
    }
  })

  it('6. Cm6CodeSurface stores onViewReady in a ref so inline callback changes never recreate EditorView', async () => {
    const surfaceRef = createRef<Cm6SurfaceHandle>()
    const readyKeys: string[] = []

    function InlineCallbackHarness({ tick }: { tick: number }) {
      const seenTickRef = useRef(tick)
      useEffect(() => {
        seenTickRef.current = tick
      }, [tick])
      return (
        <Cm6CodeSurface
          ref={surfaceRef}
          scopeKey="scope-1"
          relPath="src/stable.ts"
          value="export const x = 1\n"
          readOnly={false}
          highlightedLine={null}
          jumpTarget={null}
          wordWrap={false}
          onChange={() => {}}
          onSelectSnippet={() => {}}
          onSaveShortcut={() => {}}
          onViewReady={(key) => {
            readyKeys.push(`${key}#${seenTickRef.current}`)
          }}
        />
      )
    }

    await mountNode(<InlineCallbackHarness tick={1} />)
    await waitForCondition(() => Boolean(surfaceRef.current?.getView()))
    const initialView = surfaceRef.current!.getView()
    expect(initialView).not.toBeNull()
    expect(readyKeys).toEqual(['scope-1:src/stable.ts#1'])

    // Re-render with a brand-new inline onViewReady closure on the same stateKey -> EditorView MUST stay identical!
    await act(async () => {
      activeRoot!.render(
        <TooltipProvider delayDuration={0}>
          <InlineCallbackHarness tick={2} />
        </TooltipProvider>,
      )
    })
    expect(surfaceRef.current!.getView()).toBe(initialView)
    expect(readyKeys).toEqual(['scope-1:src/stable.ts#1'])
  })
})
