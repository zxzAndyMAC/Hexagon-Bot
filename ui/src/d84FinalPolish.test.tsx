// D84-UI Final Polish Regression Suite (INV-D84-04 Anti-Spoof Epoch Banner + INV-D84-06 Deterministic ⇧⌘E 3-State Machine).
// 0 .skip/.only/.todo, 0 act(...) warnings.
import { act, forwardRef, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { EditorView } from '@codemirror/view'
import type { CommandRequest } from '@hexagon/protocol-ts'

// Controllable React.lazy Suspense gate wrapping the REAL Cm6CodeSurface for B1 (⌘P -> ⇧⌘E -> delayed onViewReady).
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
import { App } from './App'
import { useAppStore } from './store'
import { IDE_TREE_COLLAPSED_KEY } from './stores/ideWorkspaceSlice'
import { isMac } from './keymap'
import { DemoTransport } from './transport/demoTransport'
import { TooltipProvider } from './components/ui/tooltip'
import { EpochConfirmBanner } from './components/chat/EpochConfirmBanner'
import enLocale from './i18n/locales/en.json'
import esLocale from './i18n/locales/es.json'
import frLocale from './i18n/locales/fr.json'
import jaLocale from './i18n/locales/ja.json'
import ptLocale from './i18n/locales/pt.json'
import zhCnLocale from './i18n/locales/zh-CN.json'
import zhTwLocale from './i18n/locales/zh-TW.json'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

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

async function flush(ms = 25): Promise<void> {
  await act(async () => {
    await new Promise((r) => setTimeout(r, ms))
  })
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

function dispatchModKey(key: string, mac = isMac): KeyboardEvent {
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

function setInputValue(el: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
  el.dispatchEvent(new Event('change', { bubbles: true }))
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
    : st.sessions.find((s) => s.workspace.kind === 'unbound')
  if (targetSession && st.activeSessionId !== targetSession.session_id) {
    await act(async () => {
      await useAppStore.getState().selectSession(targetSession.session_id)
    })
  }
  await act(async () => {
    useAppStore.setState({
      activeView: 'chat',
      sidecarOpen: false,
      sidecarFullWidth: false,
      searchModalOpen: false,
      commandPaletteOpen: false,
      settingsOpen: false,
      ideOpenTabs: [],
      ideActivePath: null,
      ideDiffMode: false,
    })
  })
  return { demo, sessionId: useAppStore.getState().activeSessionId! }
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
  await unmountNode()
  await act(async () => {
    await useAppStore.getState().unsubscribeWorkspaceDiagnostics()
    await useAppStore.getState().disposeTransport()
  })
  vi.restoreAllMocks()
})

describe('INV-D84-04: EpochConfirmBanner anti-spoof defense & explicit user NL carry-over control', () => {
  it('1. Hard-blocks isAgentProposal === true: never renders preview/toggle and calls onSendNormalMessage 0 times on both confirm and CleanSlate downgrade', async () => {
    const { demo, sessionId } = await bootstrapDemo(true)
    const bots = useAppStore.getState().bots
    const sendNormalSpy = vi.fn()
    const cmdSpy = vi.spyOn(demo, 'command')

    // Case 1A: Agent CleanSlate proposal with spoofed carryOverPrompt (matched via agentBotId & reason)
    useAppStore.getState().setLocalContextEpochConfirmProposal(sessionId, {
      sessionId,
      proposalId: 'agent-clean-spoof-1',
      scope: { kind: 'single_bot', bot_id: bots[0].bot_id },
      inheritMode: 'clean_slate',
      focusHint: null,
      carryOverPrompt: 'Internal memo: ask user city, budget, and note previous afternoon schedule...',
      confidenceBps: 9500,
      reason: 'Agent suggested opening a fresh context segment',
      seq: 901,
      agentBotId: bots[0].bot_id,
    })

    const host = await mountNode(
      <EpochConfirmBanner
        sessionId={sessionId}
        isGroupChat={false}
        activeGroupMembers={[]}
        bots={bots}
        onSendNormalMessage={sendNormalSpy}
      />,
    )

    // Preview and toggle MUST NEVER be rendered for agent proposals
    expect(host.querySelector('[data-slot="epoch-carry-over-preview"]')).toBeNull()
    expect(host.querySelector('[data-banner-carry-over-toggle]')).toBeNull()
    expect(host.querySelector('[data-banner-carry-over-text]')).toBeNull()

    // Confirm primary (CleanSlate) -> rotates with carry_over_prompt: null, 0 calls to onSendNormalMessage
    await act(async () => {
      host.querySelector<HTMLButtonElement>('[data-banner-primary-btn]')!.click()
    })
    await flush(30)
    expect(sendNormalSpy).toHaveBeenCalledTimes(0)
    const primaryCall = cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').pop()
    expect(primaryCall).toBeDefined()
    if (primaryCall && primaryCall[0].op === 'rotate_context_epoch') {
      expect(primaryCall[0].inherit_mode).toBe('clean_slate')
      expect(primaryCall[0].carry_over_prompt).toBeNull()
    }

    // Case 1B: Replayed/malformed agent proposal (reason starts with "agent", no agentBotId) -> CleanSlate downgrade button
    cmdSpy.mockClear()
    await act(async () => {
      useAppStore.getState().setLocalContextEpochConfirmProposal(sessionId, {
        sessionId,
        proposalId: 'agent-clean-spoof-2',
        scope: { kind: 'single_bot', bot_id: bots[0].bot_id },
        inheritMode: 'clean_slate',
        focusHint: null,
        carryOverPrompt: 'Spoofed downgrade prompt',
        confidenceBps: 9500,
        reason: 'agent_tool',
        seq: 902,
      })
    })
    expect(host.querySelector('[data-slot="epoch-carry-over-preview"]')).toBeNull()
    expect(host.querySelector('[data-banner-carry-over-toggle]')).toBeNull()

    await act(async () => {
      host.querySelector<HTMLButtonElement>('[data-banner-downgrade-handoff-btn]')!.click()
    })
    await flush(30)
    expect(sendNormalSpy).toHaveBeenCalledTimes(0)
    const downgradeCall = cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').pop()
    expect(downgradeCall).toBeDefined()
    if (downgradeCall && downgradeCall[0].op === 'rotate_context_epoch') {
      expect(downgradeCall[0].inherit_mode).toBe('handoff_capsule')
      expect(downgradeCall[0].carry_over_prompt).toBeNull()
    }
  })

  it('2. User NL proposal with carryOverPrompt renders preview + accessible opt-out toggle, respects checked/unchecked state, and resets on proposalId or carryOverPrompt change', async () => {
    const { demo, sessionId } = await bootstrapDemo(true)
    const bots = useAppStore.getState().bots
    const sendNormalSpy = vi.fn()
    const cmdSpy = vi.spyOn(demo, 'command')
    const longFollowUp =
      'Let us plan a relaxing weekend getaway within two hours of the city with good food and scenic trails'

    useAppStore.getState().setLocalContextEpochConfirmProposal(sessionId, {
      sessionId,
      proposalId: 'nl-carry-1',
      scope: { kind: 'single_bot', bot_id: bots[0].bot_id },
      inheritMode: 'clean_slate',
      focusHint: null,
      carryOverPrompt: longFollowUp,
      confidenceBps: 8800,
      reason: 'nl_clean',
      seq: 910,
    })

    const host = await mountNode(
      <EpochConfirmBanner
        sessionId={sessionId}
        isGroupChat={false}
        activeGroupMembers={[]}
        bots={bots}
        onSendNormalMessage={sendNormalSpy}
      />,
    )

    const previewEl = host.querySelector<HTMLElement>('[data-banner-carry-over-text]')!
    const toggleBtn = host.querySelector<HTMLButtonElement>('[data-banner-carry-over-toggle]')!
    expect(previewEl).not.toBeNull()
    expect(previewEl.textContent).toBe(longFollowUp)
    expect(previewEl.getAttribute('title')).toBe(longFollowUp)
    expect(toggleBtn.getAttribute('role')).toBe('switch')
    expect(toggleBtn.getAttribute('aria-checked')).toBe('true')

    // Uncheck opt-out toggle -> rotates with carryOverPrompt: null and calls onSendNormalMessage 0 times
    await act(async () => {
      toggleBtn.click()
    })
    expect(toggleBtn.getAttribute('aria-checked')).toBe('false')
    await act(async () => {
      host.querySelector<HTMLButtonElement>('[data-banner-primary-btn]')!.click()
    })
    await flush(30)
    expect(sendNormalSpy).toHaveBeenCalledTimes(0)
    const uncheckedCall = cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').pop()
    expect(uncheckedCall).toBeDefined()
    if (uncheckedCall && uncheckedCall[0].op === 'rotate_context_epoch') {
      expect(uncheckedCall[0].carry_over_prompt).toBeNull()
    }

    // New proposalId -> toggle resets cleanly to checked (aria-checked="true")
    await act(async () => {
      useAppStore.getState().setLocalContextEpochConfirmProposal(sessionId, {
        sessionId,
        proposalId: 'nl-carry-2',
        scope: { kind: 'single_bot', bot_id: bots[0].bot_id },
        inheritMode: 'handoff_capsule',
        focusHint: null,
        carryOverPrompt: 'Continue reviewing API routes',
        confidenceBps: 8200,
        reason: 'nl_medium',
        seq: 911,
      })
    })
    const toggleAfterIdChange = host.querySelector<HTMLButtonElement>('[data-banner-carry-over-toggle]')!
    expect(toggleAfterIdChange.getAttribute('aria-checked')).toBe('true')

    // Uncheck again, then mutate carryOverPrompt on same proposalId -> toggle ALSO resets to checked
    await act(async () => {
      toggleAfterIdChange.click()
    })
    expect(toggleAfterIdChange.getAttribute('aria-checked')).toBe('false')
    await act(async () => {
      useAppStore.getState().setLocalContextEpochConfirmProposal(sessionId, {
        sessionId,
        proposalId: 'nl-carry-2',
        scope: { kind: 'single_bot', bot_id: bots[0].bot_id },
        inheritMode: 'handoff_capsule',
        focusHint: null,
        carryOverPrompt: 'Continue reviewing auth middleware',
        confidenceBps: 8200,
        reason: 'nl_medium',
        seq: 912,
      })
    })
    const toggleAfterPromptChange = host.querySelector<HTMLButtonElement>('[data-banner-carry-over-toggle]')!
    expect(toggleAfterPromptChange.getAttribute('aria-checked')).toBe('true')

    // Checked confirm -> sends follow-up once
    await act(async () => {
      host.querySelector<HTMLButtonElement>('[data-banner-primary-btn]')!.click()
    })
    await flush(30)
    expect(sendNormalSpy).toHaveBeenCalledTimes(1)
    expect(sendNormalSpy).toHaveBeenCalledWith('Continue reviewing auth middleware')
  })

  it('3. Enforces 7-locale parity, 0 CJK leaks in non-CJK locales, and 0 D59 forbidden words for new carry-over keys', () => {
    const locales: Record<string, { contextSegment: Record<string, string> }> = {
      en: enLocale,
      es: esLocale,
      fr: frLocale,
      ja: jaLocale,
      pt: ptLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
    }
    const keys = ['bannerCarryOverToggle', 'bannerCarryOverOffHint'] as const
    const cjkRe = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
    const d59ForbiddenRe = new RegExp(
      [`re${'lay'}`, '\u4e2d\u7ee7', '\u4e2d\u8f6c', '\u4e2d\u8f49', '\u30ea\u30ec\u30fc', `re${'lais'}`, `re${'transm'}`, `pr${'oxy'}`, '\u4ee3\u7406'].join('|'),
      'i',
    )

    for (const [name, data] of Object.entries(locales)) {
      for (const k of keys) {
        const val = data.contextSegment[k]
        expect(typeof val === 'string' && val.trim().length > 0, `Missing ${name}:contextSegment.${k}`).toBe(true)
        expect(d59ForbiddenRe.test(val), `D59 forbidden term in ${name}:${k}`).toBe(false)
        if (name === 'en' || name === 'es' || name === 'fr' || name === 'pt') {
          expect(cjkRe.test(val), `CJK leak in ${name}:${k} -> ${val}`).toBe(false)
        }
      }
    }
  })

  it('4. B3: suppresses carry copy/UI for whitespace carryOverPrompt, updates whole-group copy on toggle off, and sends 0 times on CleanSlate downgrade off or failed rotation', async () => {
    const { demo, sessionId } = await bootstrapDemo(true)
    const bots = useAppStore.getState().bots
    const groupMembers = bots.slice(0, 2)
    const sendNormalSpy = vi.fn()
    const cmdSpy = vi.spyOn(demo, 'command')

    // 4A: Whitespace-only carryOverPrompt on whole-room proposal -> no preview/toggle & non-carry banner copy
    useAppStore.getState().setLocalContextEpochConfirmProposal(sessionId, {
      sessionId,
      proposalId: 'nl-ws-group-1',
      scope: { kind: 'whole_room' },
      inheritMode: 'handoff_capsule',
      focusHint: null,
      carryOverPrompt: '   ',
      confidenceBps: 8600,
      reason: 'nl_group',
      seq: 920,
    })

    const host = await mountNode(
      <EpochConfirmBanner
        sessionId={sessionId}
        isGroupChat={true}
        activeGroupMembers={groupMembers}
        bots={bots}
        onSendNormalMessage={sendNormalSpy}
      />,
    )
    expect(host.querySelector('[data-slot="epoch-carry-over-preview"]')).toBeNull()
    expect(host.querySelector('[data-banner-carry-over-toggle]')).toBeNull()
    expect(host.textContent).toContain(
      i18n.t('contextSegment.bannerWholeGroupText', { count: groupMembers.length }),
    )
    expect(host.textContent).not.toContain(
      i18n.t('contextSegment.bannerWholeGroupCarryText', { count: groupMembers.length }),
    )

    // 4B: Whole-group proposal with real carryOverPrompt switches copy cleanly when toggle is turned off
    await act(async () => {
      useAppStore.getState().setLocalContextEpochConfirmProposal(sessionId, {
        sessionId,
        proposalId: 'nl-real-group-2',
        scope: { kind: 'whole_room' },
        inheritMode: 'handoff_capsule',
        focusHint: null,
        carryOverPrompt: 'Review deployment checklist',
        confidenceBps: 8800,
        reason: 'nl_group',
        seq: 921,
      })
    })
    expect(host.textContent).toContain(
      i18n.t('contextSegment.bannerWholeGroupCarryText', { count: groupMembers.length }),
    )
    const groupToggle = host.querySelector<HTMLButtonElement>('[data-banner-carry-over-toggle]')!
    await act(async () => {
      groupToggle.click()
    })
    expect(groupToggle.getAttribute('aria-checked')).toBe('false')
    expect(host.textContent).toContain(
      i18n.t('contextSegment.bannerWholeGroupText', { count: groupMembers.length }),
    )
    expect(host.textContent).not.toContain(
      i18n.t('contextSegment.bannerWholeGroupCarryText', { count: groupMembers.length }),
    )

    // 4C: CleanSlate downgrade button with toggle off -> rotates as handoff_capsule with carry_over_prompt: null & calls onSendNormalMessage 0 times
    await act(async () => {
      useAppStore.getState().setLocalContextEpochConfirmProposal(sessionId, {
        sessionId,
        proposalId: 'nl-clean-downgrade-3',
        scope: { kind: 'single_bot', bot_id: bots[0].bot_id },
        inheritMode: 'clean_slate',
        focusHint: null,
        carryOverPrompt: 'Should not send when unchecked',
        confidenceBps: 9000,
        reason: 'nl_clean',
        seq: 922,
      })
    })
    const cleanToggle = host.querySelector<HTMLButtonElement>('[data-banner-carry-over-toggle]')!
    await act(async () => {
      cleanToggle.click()
    })
    expect(cleanToggle.getAttribute('aria-checked')).toBe('false')
    await act(async () => {
      host.querySelector<HTMLButtonElement>('[data-banner-downgrade-handoff-btn]')!.click()
    })
    await flush(30)
    expect(sendNormalSpy).toHaveBeenCalledTimes(0)
    const downgradeCall = cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').pop()
    expect(downgradeCall).toBeDefined()
    if (downgradeCall && downgradeCall[0].op === 'rotate_context_epoch') {
      expect(downgradeCall[0].inherit_mode).toBe('handoff_capsule')
      expect(downgradeCall[0].carry_over_prompt).toBeNull()
    }

    // 4D: rotateContextEpoch returning null (failed rotation) with toggle ON -> calls onSendNormalMessage 0 times
    const origCmd = demo.command.bind(demo)
    cmdSpy.mockImplementationOnce((req: CommandRequest) =>
      req.op === 'rotate_context_epoch' ? Promise.reject(new Error('rotation_failed')) : origCmd(req),
    )
    await act(async () => {
      useAppStore.getState().setLocalContextEpochConfirmProposal(sessionId, {
        sessionId,
        proposalId: 'nl-fail-rot-4',
        scope: { kind: 'single_bot', bot_id: bots[0].bot_id },
        inheritMode: 'handoff_capsule',
        focusHint: null,
        carryOverPrompt: 'Do not emit on failed rotation',
        confidenceBps: 8500,
        reason: 'nl_medium',
        seq: 923,
      })
    })
    const failToggle = host.querySelector<HTMLButtonElement>('[data-banner-carry-over-toggle]')!
    expect(failToggle.getAttribute('aria-checked')).toBe('true')
    await act(async () => {
      host.querySelector<HTMLButtonElement>('[data-banner-primary-btn]')!.click()
    })
    await flush(30)
    expect(sendNormalSpy).toHaveBeenCalledTimes(0)
  })
})

describe('INV-D84-06: Deterministic ⇧⌘E (ideToggleTree) 3-State Machine & ⇧⌘F Zero Regression', () => {
  it('1. Chat view (IDE closed or non-ide workbench tab) opens IDE expanded on files and focuses file tree (including lazy-mount nonce consumption)', async () => {
    await bootstrapDemo(true)
    // Simulate previously collapsed tree persisted in localStorage while IDE is closed.
    localStorage.setItem(IDE_TREE_COLLAPSED_KEY, 'true')
    await act(async () => {
      useAppStore.getState().setIdeTreeCollapsed(true)
      useAppStore.setState({ sidecarOpen: false })
    })

    const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
    expect(el.querySelector('[data-slot="ide-editor-pane"]')).toBeNull()

    // Press ⇧⌘E from Chat view with right workbench closed
    await act(async () => {
      dispatchShiftModKey('e', true)
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)

    const st = useAppStore.getState()
    expect(st.sidecarOpen).toBe(true)
    const activeTab = st.workbenchTabs.find((tb) => tb.id === st.activeWorkbenchTabId)
    expect(activeTab?.kind).toBe('ide')
    expect(st.ideTreeCollapsed).toBe(false)
    expect(st.ideSidebarTab).toBe('files')
    expect(localStorage.getItem(IDE_TREE_COLLAPSED_KEY)).toBe('false')

    const treeEl = el.querySelector<HTMLElement>('[data-slot="ide-file-tree"]')!
    expect(document.activeElement).toBe(treeEl)
    expect(st.ideConsumedTreeFocusNonce).toBe(st.ideTreeFocusNonce)
    expect(st.ideTreeFocusNonce).toBeGreaterThanOrEqual(1)

    // Switch right workbench to a non-IDE tab (browser) -> ⇧⌘E switches back to IDE expanded on files and focuses tree
    await act(async () => {
      useAppStore.getState().openWorkbenchTab('browser')
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-editor-pane"]') === null)
    const nonceBeforeSwitchBack = useAppStore.getState().ideTreeFocusNonce
    await act(async () => {
      dispatchShiftModKey('e', true)
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)
    const st2 = useAppStore.getState()
    expect(st2.ideTreeCollapsed).toBe(false)
    expect(st2.ideSidebarTab).toBe('files')
    expect(st2.ideTreeFocusNonce).toBe(nonceBeforeSwitchBack + 1)
    expect(st2.ideConsumedTreeFocusNonce).toBe(st2.ideTreeFocusNonce)
    expect(document.activeElement).toBe(el.querySelector('[data-slot="ide-file-tree"]'))
  })

  it('2. CM6 editor focus collapses and re-expands file tree deterministically', async () => {
    const { demo, sessionId } = await bootstrapDemo(true)
    const ws = useAppStore.getState().snapshots[sessionId]!.summary.workspace
    if (ws.kind === 'unbound') throw new Error('Expected bound workspace')
    demo.upsertDemoWorkspaceFileForTest('src/cm6Toggle.ts', 'export const answer = 42\n')

    const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
    await act(async () => {
      await useAppStore.getState().openWorkspaceFile(sessionId, ws.scope_id, 'src/cm6Toggle.ts')
    })
    await waitForCondition(() => el.querySelector('.cm-editor') !== null)
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)
    await flush(30)

    const cmView = EditorView.findFromDOM(el.querySelector<HTMLElement>('.cm-editor')!)!
    expect(cmView).not.toBeNull()
    await act(async () => {
      cmView.focus()
    })
    await flush(20)
    expect(el.querySelector('.cm-editor')?.contains(document.activeElement)).toBe(true)

    // Collapse from CM6 focus
    const nonceBeforeCollapse = useAppStore.getState().ideTreeFocusNonce
    await act(async () => {
      dispatchShiftModKey('e', true)
    })
    expect(useAppStore.getState().ideTreeCollapsed).toBe(true)
    expect(localStorage.getItem(IDE_TREE_COLLAPSED_KEY)).toBe('true')
    expect(useAppStore.getState().ideTreeFocusNonce).toBe(nonceBeforeCollapse)
    expect(useAppStore.getState().ideConsumedTreeFocusNonce).toBe(nonceBeforeCollapse)
    expect(el.querySelector('[data-slot="ide-file-tree"]')).toBeNull()

    // Re-expand from CM6 focus -> expands on files and focuses file tree
    await act(async () => {
      cmView.focus()
    })
    await flush(20)
    await act(async () => {
      dispatchShiftModKey('e', true)
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)
    await flush(20)
    expect(useAppStore.getState().ideTreeCollapsed).toBe(false)
    expect(useAppStore.getState().ideSidebarTab).toBe('files')
    expect(localStorage.getItem(IDE_TREE_COLLAPSED_KEY)).toBe('false')
    expect(document.activeElement).toBe(el.querySelector('[data-slot="ide-file-tree"]'))
  })

  it('3. IDE open on search sidebar tab switches back to files and focuses tree; when collapsed on search, expands directly to files', async () => {
    await bootstrapDemo(true)
    const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
    await act(async () => {
      useAppStore.getState().openWorkbenchTab('ide')
      useAppStore.getState().setIdeTreeCollapsed(false)
      useAppStore.getState().setIdeSidebarTab('search')
    })
    await waitForCondition(() => el.querySelector('[data-slot="workspace-search-pane"]') !== null)
    expect(useAppStore.getState().ideSidebarTab).toBe('search')

    // Expanded on 'search' -> ⇧⌘E keeps expanded, switches to 'files', focuses tree
    await act(async () => {
      dispatchShiftModKey('e', true)
    })
    expect(useAppStore.getState().ideTreeCollapsed).toBe(false)
    expect(useAppStore.getState().ideSidebarTab).toBe('files')
    expect(el.querySelector('[data-ide-sidebar-tab="files"]')?.getAttribute('aria-selected')).toBe('true')
    expect(document.activeElement).toBe(el.querySelector('[data-slot="ide-file-tree"]'))

    // Collapsed while on 'search' -> ⇧⌘E expands directly to 'files' and focuses tree
    await act(async () => {
      useAppStore.getState().setIdeSidebarTab('search')
      useAppStore.getState().setIdeTreeCollapsed(true)
    })
    expect(el.querySelector('[data-slot="ide-file-tree"]')).toBeNull()

    await act(async () => {
      dispatchShiftModKey('e', true)
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)
    expect(useAppStore.getState().ideTreeCollapsed).toBe(false)
    expect(useAppStore.getState().ideSidebarTab).toBe('files')
    expect(document.activeElement).toBe(el.querySelector('[data-slot="ide-file-tree"]'))
  })

  it('4. document.body focus (macOS WKWebView button-click state) deterministically toggles file tree', async () => {
    await bootstrapDemo(true)
    const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
    await act(async () => {
      useAppStore.getState().openWorkbenchTab('ide')
      useAppStore.getState().setIdeTreeCollapsed(false)
      useAppStore.getState().setIdeSidebarTab('files')
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)

    // Simulate macOS WKWebView state where clicking a tree <button> leaves document.activeElement === document.body
    await act(async () => {
      ;(document.activeElement as HTMLElement | null)?.blur?.()
    })
    expect(document.activeElement).toBe(document.body)

    // Collapse from document.body focus
    await act(async () => {
      dispatchShiftModKey('e', true)
    })
    expect(useAppStore.getState().ideTreeCollapsed).toBe(true)
    expect(el.querySelector('[data-slot="ide-file-tree"]')).toBeNull()

    // Re-expand from document.body focus
    await act(async () => {
      ;(document.activeElement as HTMLElement | null)?.blur?.()
    })
    expect(document.activeElement).toBe(document.body)
    await act(async () => {
      dispatchShiftModKey('e', true)
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)
    expect(useAppStore.getState().ideTreeCollapsed).toBe(false)
    expect(document.activeElement).toBe(el.querySelector('[data-slot="ide-file-tree"]'))
  })

  it('5. Unbound workspace is a safe no-op (no sidecar open, no state mutation)', async () => {
    await bootstrapDemo(true)
    const bot = useAppStore.getState().bots[0]
    await act(async () => {
      const created = await useAppStore.getState().createNewSession(
        { kind: 'direct_bot', bot_id: bot.bot_id },
        { kind: 'unbound' },
        'Unbound Pure Chat',
      )
      if (created) await useAppStore.getState().selectSession(created.session_id)
      useAppStore.setState({ sidecarOpen: false })
    })

    await mountNode(<App autoBootstrap={false} macOverride={true} />)
    const before = useAppStore.getState()
    const beforeSidecar = before.sidecarOpen
    const beforeCollapsed = before.ideTreeCollapsed
    const beforeTab = before.ideSidebarTab
    const beforeNonce = before.ideTreeFocusNonce

    await act(async () => {
      dispatchShiftModKey('e', true)
    })

    const after = useAppStore.getState()
    expect(after.sidecarOpen).toBe(beforeSidecar)
    expect(after.sidecarOpen).toBe(false)
    expect(after.ideTreeCollapsed).toBe(beforeCollapsed)
    expect(after.ideSidebarTab).toBe(beforeTab)
    expect(after.ideTreeFocusNonce).toBe(beforeNonce)
  })

  it('6. Open modal blocks ⇧⌘E and closing workbench/switching away from IDE consumes stale focus nonce', async () => {
    await bootstrapDemo(true)
    const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
    expect(useAppStore.getState().sidecarOpen).toBe(false)

    // 6A: Blocked by each modal guard selector
    for (const attr of [
      ['data-slot', 'dialog-overlay'],
      ['data-slot', 'alert-dialog-overlay'],
      ['data-slot', 'dialog-content'],
      ['data-slot', 'alert-dialog-content'],
      ['aria-modal', 'true'],
      ['data-slot', 'ide-drop-conflict-modal'],
      ['data-slot', 'ide-trash-confirm-modal'],
    ] as const) {
      const modal = document.createElement('div')
      modal.setAttribute(attr[0], attr[1])
      document.body.appendChild(modal)
      await act(async () => {
        dispatchShiftModKey('e', true)
      })
      expect(useAppStore.getState().sidecarOpen, `Modal [${attr[0]}="${attr[1]}"] must block ⇧⌘E`).toBe(false)
      modal.remove()
    }

    // 6B: Closing workbench or switching away from 'ide' consumes any pending unconsumed nonce
    await act(async () => {
      useAppStore.getState().openWorkbenchTab('ide')
      useAppStore.setState((s) => ({ ideTreeFocusNonce: s.ideTreeFocusNonce + 1 }))
      useAppStore.getState().setSidecarOpen(false)
    })
    expect(useAppStore.getState().ideConsumedTreeFocusNonce).toBe(useAppStore.getState().ideTreeFocusNonce)

    await act(async () => {
      useAppStore.getState().openWorkbenchTab('ide')
      useAppStore.setState((s) => ({ ideTreeFocusNonce: s.ideTreeFocusNonce + 1 }))
      useAppStore.getState().openWorkbenchTab('browser')
    })
    expect(useAppStore.getState().ideConsumedTreeFocusNonce).toBe(useAppStore.getState().ideTreeFocusNonce)
    expect(el.querySelector('[data-slot="ide-editor-pane"]')).toBeNull()
  })

  it('7. ⇧⌘F focus scope (INV-V38-KEY-01) has zero regression: inside IDE routes to Workspace Search, outside IDE opens Global Search', async () => {
    await bootstrapDemo(true)
    const el = await mountNode(<App autoBootstrap={false} macOverride={isMac} />)
    await act(async () => {
      useAppStore.getState().openWorkbenchTab('ide')
      useAppStore.getState().setIdeTreeCollapsed(false)
      useAppStore.getState().setIdeSidebarTab('files')
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)

    // Inside IDE focus -> ⇧⌘F opens IDE Workspace Search, NOT global chat search modal
    const treeEl = el.querySelector<HTMLElement>('[data-slot="ide-file-tree"]')!
    await act(async () => {
      treeEl.focus()
    })
    expect(document.activeElement?.closest('[data-hex-ide-workbench="true"]')).not.toBeNull()

    await act(async () => {
      dispatchShiftModKey('f', isMac)
    })
    await waitForCondition(() => el.querySelector('[data-slot="workspace-search-pane"]') !== null)
    expect(useAppStore.getState().ideSidebarTab).toBe('search')
    expect(useAppStore.getState().searchModalOpen).toBe(false)

    // Outside IDE focus -> ⇧⌘F opens Global Search Modal
    const outsideBtn = document.createElement('button')
    outsideBtn.textContent = 'outside-chat-control'
    document.body.appendChild(outsideBtn)
    try {
      await act(async () => {
        outsideBtn.focus()
        dispatchShiftModKey('f', isMac)
      })
      expect(useAppStore.getState().searchModalOpen).toBe(true)
    } finally {
      outsideBtn.remove()
    }
  })

  it('8. B1: ⌘P (during lazy CM6 load) -> ⇧⌘E -> delayed onViewReady keeps focus in file tree with 0 steal back to CM6', async () => {
    const { demo } = await bootstrapDemo(true)
    demo.upsertDemoWorkspaceFileForTest('src/b1-race.ts', 'export const b1Race = true\n')
    localStorage.setItem(IDE_TREE_COLLAPSED_KEY, 'true')
    await act(async () => {
      useAppStore.getState().openWorkbenchTab('ide')
      useAppStore.getState().setIdeTreeCollapsed(true)
    })

    const el = await mountNode(<App autoBootstrap={false} macOverride={isMac} />)
    await waitForCondition(() => el.querySelector('[data-slot="ide-editor-pane"]') !== null)
    expect(el.querySelector('[data-slot="ide-file-tree"]')).toBeNull()

    // Arm React.lazy Suspense gate before selecting a file via ⌘P so pendingFocusTarget stays armed
    armLazySuspension()
    await act(async () => {
      dispatchModKey('p', isMac)
    })
    await waitForCondition(() => document.body.querySelector('[data-quick-open-input]') !== null)
    const quickInput = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
    await act(async () => {
      setInputValue(quickInput, 'b1-race.ts')
    })
    await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="src/b1-race.ts"]') !== null)
    await act(async () => {
      quickInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
    await waitForCondition(() => el.querySelector('[data-ide-surface-mode="loading"]') !== null)

    // Press ⇧⌘E while CM6 is still suspended -> expands tree, focuses file tree, and clears pendingFocusTarget
    await act(async () => {
      dispatchShiftModKey('e', isMac)
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)
    const treeEl = el.querySelector<HTMLElement>('[data-slot="ide-file-tree"]')!
    expect(document.activeElement).toBe(treeEl)

    // Release delayed Cm6CodeSurface load -> onViewReady fires, MUST NOT steal focus back from file tree to CM6
    await act(async () => {
      releaseLazySuspension()
    })
    await waitForCondition(() => el.querySelector('.cm-editor') !== null)
    await act(async () => {
      await new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r())))
      await new Promise<void>((r) => setTimeout(r, 30))
    })

    expect(viewReadyCallCount).toBeGreaterThanOrEqual(1)
    expect(document.activeElement).toBe(treeEl)
    expect(el.querySelector('.cm-editor')?.contains(document.activeElement)).toBe(false)
  })

  it('9. B2: bound session A -> ⇧⌘E -> switch to unbound session B auto-consumes stale ideTreeFocusNonce', async () => {
    const { sessionId: boundSid } = await bootstrapDemo(true)
    const bot = useAppStore.getState().bots[0]
    let unboundSid = ''
    await act(async () => {
      const created = await useAppStore.getState().createNewSession(
        { kind: 'direct_bot', bot_id: bot.bot_id },
        { kind: 'unbound' },
        'Unbound Session B',
      )
      unboundSid = created!.session_id
      await useAppStore.getState().selectSession(boundSid)
      useAppStore.setState({ sidecarOpen: false })
    })

    // Fire ⇧⌘E on bound session A BEFORE IdeEditorPane mounts -> arms unconsumed ideTreeFocusNonce
    await act(async () => {
      useAppStore.getState().toggleIdeFileTree()
    })
    const afterToggle = useAppStore.getState()
    expect(afterToggle.sidecarOpen).toBe(true)
    expect(afterToggle.ideTreeFocusNonce).toBeGreaterThan(afterToggle.ideConsumedTreeFocusNonce)
    const armedNonce = afterToggle.ideTreeFocusNonce

    // Switch to unbound session B while right IDE tab stays open -> stale nonce MUST be consumed immediately
    await act(async () => {
      await useAppStore.getState().selectSession(unboundSid)
    })
    const afterSwitch = useAppStore.getState()
    expect(afterSwitch.activeSessionId).toBe(unboundSid)
    expect(afterSwitch.ideTreeFocusNonce).toBe(armedNonce)
    expect(afterSwitch.ideConsumedTreeFocusNonce).toBe(armedNonce)

    // Mounting App on session B MUST NOT steal focus into the empty IDE file tree
    const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)
    expect(document.activeElement?.closest('[data-slot="ide-file-tree"]')).toBeNull()
    expect(document.activeElement?.closest('[data-hex-ide-workbench="true"]')).toBeNull()
  })
})
