// W34A-v3.4.1 UX Polish Regression Tests (<= 600L, 0 React act warnings):
// - ArchivedSessionsPanel in Settings -> Storage & Memory (filter, restore, Delete confirmation Dialog + Escape isolation)
// - <= 1-Click Project IDE Openers across SidebarProjectsSection, ProjectsView (0 prior sessions!), and ChatHeader
// - R2 Micro-Fixes: GlobalProjectMemoryPanel IME Enter guard & Escape inside GlobalSettingsDialog, EcosystemImportPanel rescan close guard.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { QueryResponse } from '@hexagon/protocol-ts'
import i18n from './i18n'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import { TooltipProvider } from './components/ui/tooltip'
import { StorageMemoryPanel } from './components/settings/StorageMemoryPanel'
import { GlobalSettingsDialog } from './components/shell/GlobalSettingsDialog'
import { EcosystemImportPanel } from './components/settings/EcosystemImportPanel'
import { SidebarProjectsSection } from './components/shell/SidebarProjectsSection'
import { ProjectsView } from './components/views/ProjectsView'
import { ChatHeader } from './components/chat/ChatHeader'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function renderNode(node: ReactNode) {
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
}

async function flush() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
  })
}

function setInputVal(el: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
  setter.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  demo = new DemoTransport()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('W34A-v3.4.1 Req 1: Archived Sessions Panel in Settings -> Storage & Memory', () => {
  it('renders archived sessions with sanitized badges, filters by keyword, restores to active sidebar, and confirms ledger-preserving delete', async () => {
    // Archive an additional active session so we can test both Restore and Delete
    const activeSid = useAppStore.getState().sessions[0]!.session_id
    await act(async () => {
      await useAppStore.getState().updateSessionMeta(activeSid, { archived: true })
    })
    expect(useAppStore.getState().sessions.some((s) => s.session_id === activeSid)).toBe(false)

    await renderNode(<StorageMemoryPanel />)
    await flush()

    const panel = container!.querySelector('[data-slot="archived-sessions-panel"]')!
    expect(panel).not.toBeNull()
    expect(panel.querySelector('[data-archived-sessions-count]')!.textContent).toBe('2')

    // Sanitized badge never leaks raw dir- or git- hashes
    const badges = [...panel.querySelectorAll('[data-archived-session-badge]')].map((el) => el.textContent ?? '')
    for (const text of badges) {
      expect(text).not.toMatch(/^(git|dir)-[0-9a-f]{8,}/i)
    }

    // Keyword filter narrows list
    const searchInput = panel.querySelector<HTMLInputElement>('[data-archived-sessions-search]')!
    await act(async () => {
      setInputVal(searchInput, 'Release Notes')
    })
    expect(panel.querySelectorAll('[data-archived-session-row]').length).toBe(1)
    expect(panel.querySelector('[data-archived-session-row="sess-demo-archived-1"]')).not.toBeNull()

    // Clear search
    await act(async () => {
      setInputVal(searchInput, '')
    })
    expect(panel.querySelectorAll('[data-archived-session-row]').length).toBe(2)

    // 1-click Restore moves session back to active sidebar & updates count
    await act(async () => {
      panel.querySelector<HTMLButtonElement>(`[data-archived-session-restore="${activeSid}"]`)!.click()
    })
    await flush()
    expect(useAppStore.getState().sessions.some((s) => s.session_id === activeSid && !s.archived)).toBe(true)
    expect(panel.querySelector('[data-archived-sessions-count]')!.textContent).toBe('1')

    // Delete opens confirmation dialog with initial focus on Cancel; Escape cancels cleanly
    await act(async () => {
      panel.querySelector<HTMLButtonElement>('[data-archived-session-delete="sess-demo-archived-1"]')!.click()
    })
    await flush()
    const confirmDialog = document.querySelector('[data-slot="archived-delete-confirm-dialog"]')!
    expect(confirmDialog).not.toBeNull()
    expect(confirmDialog.querySelector('[data-slot="archived-delete-ledger-note"]')).not.toBeNull()
    const cancelBtn = confirmDialog.querySelector<HTMLButtonElement>('[data-archived-delete-cancel]')!
    expect(document.activeElement).toBe(cancelBtn)

    // Cancel via Cancel button closes dialog without deleting
    await act(async () => {
      cancelBtn.click()
    })
    await flush()
    expect(document.querySelector('[data-slot="archived-delete-confirm-dialog"]')).toBeNull()
    expect(useAppStore.getState().archivedSessions.some((s) => s.session_id === 'sess-demo-archived-1')).toBe(true)

    // Re-open and confirm permanent ledger-preserving delete
    await act(async () => {
      panel.querySelector<HTMLButtonElement>('[data-archived-session-delete="sess-demo-archived-1"]')!.click()
    })
    await flush()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-archived-delete-confirm]')!.click()
    })
    await flush()
    expect(useAppStore.getState().archivedSessions.length).toBe(0)
    expect(panel.querySelector('[data-slot="archived-sessions-empty"]')).not.toBeNull()
  })
})

describe('W34A-v3.4.1 Req 2: <= 1-Click Open Project in IDE Across All 3 Entry Points', () => {
  it('Entry Point A (SidebarProjectsSection): hover buttons & right-click context menu open Built-in IDE and External Editor', async () => {
    const editorSpy = vi.spyOn(demo, 'openInEditor')
    const terminalSpy = vi.spyOn(demo, 'openInTerminal')
    await act(async () => {
      useAppStore.setState({ activeView: 'projects', sidecarOpen: false, sidecarTab: 'browser' })
    })

    await renderNode(<SidebarProjectsSection />)
    await flush()

    const scopeId = useAppStore.getState().boundWorkspaces[0]!.scope_id
    const ideBtn = container!.querySelector<HTMLButtonElement>(`[data-sidebar-project-builtin-ide="${scopeId}"]`)!
    const extBtn = container!.querySelector<HTMLButtonElement>(`[data-sidebar-project-external-editor="${scopeId}"]`)!
    expect(ideBtn).not.toBeNull()
    expect(extBtn).not.toBeNull()
    // Tooltip names configured preferred_editor (Demo default is 'cursor' -> Cursor)
    expect(extBtn.title).toContain('Cursor')

    await act(async () => {
      ideBtn.click()
    })
    await flush()

    const afterIde = useAppStore.getState()
    expect(afterIde.activeView).toBe('chat')
    expect(afterIde.sidecarOpen).toBe(true)
    expect(afterIde.sidecarTab).toBe('ide')
    const activeWbTab = afterIde.workbenchTabs.find((tb) => tb.id === afterIde.activeWorkbenchTabId)
    expect(activeWbTab?.kind).toBe('ide')
    expect(afterIde.workspaceFilesByKey[`${scopeId}:`]?.length ?? 0).toBeGreaterThan(0)

    await act(async () => {
      extBtn.click()
    })
    await flush()
    expect(editorSpy).toHaveBeenCalledTimes(1)
    expect(editorSpy.mock.calls[0][0].scopeId).toBe(scopeId)

    // Right-click ContextMenu exposes all 4 IDE/Session actions
    const row = container!.querySelector<HTMLElement>(`[data-sidebar-project-row="${scopeId}"]`)!
    await act(async () => {
      row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 40, clientY: 40 }))
    })
    await flush()
    expect(document.querySelector(`[data-sidebar-project-ctx-builtin-ide="${scopeId}"]`)).not.toBeNull()
    expect(document.querySelector(`[data-sidebar-project-ctx-external-editor="${scopeId}"]`)).not.toBeNull()
    const ctxTerm = document.querySelector<HTMLElement>(`[data-sidebar-project-ctx-external-terminal="${scopeId}"]`)!
    expect(ctxTerm).not.toBeNull()
    expect(document.querySelector(`[data-sidebar-project-ctx-new-session="${scopeId}"]`)).not.toBeNull()

    await act(async () => {
      ctxTerm.click()
    })
    await flush()
    expect(terminalSpy).toHaveBeenCalledTimes(1)
    expect(terminalSpy.mock.calls[0][0].scopeId).toBe(scopeId)
  })

  it('Entry Point B (ProjectsView): renders Built-in IDE / External Editor / Terminal even with 0 prior sessions and auto-binds cleanly', async () => {
    const scopeZero = `dir-${'9'.repeat(64)}`
    const scopeOther = `dir-${'8'.repeat(64)}`
    const now = Date.now()
    const termSpy = vi.spyOn(demo, 'openInTerminal')

    await act(async () => {
      useAppStore.setState({
        activeView: 'projects',
        activeSessionId: 'sess-unrelated',
        boundWorkspaces: [
          { kind: 'directory', scope_id: scopeZero, dir_hash: '9'.repeat(64), display_name: 'FreshProject' },
        ],
        projects: [
          {
            project_id: 'proj-fresh',
            display_name: 'FreshProject',
            kind: 'plain_folder',
            workspace: { kind: 'directory', scope_id: scopeZero, dir_hash: '9'.repeat(64), display_name: 'FreshProject' },
            default_bot_id: null,
            rules_markdown: '',
            pinned: false,
            archived: false,
            rev: 1,
            created_at_ms: now,
            updated_at_ms: now,
          },
        ],
        sessions: [
          {
            session_id: 'sess-unrelated',
            host_id: { kind: 'local_host' },
            title: 'Unrelated workspace session',
            target: { kind: 'direct_bot', bot_id: 'bot-architect' },
            workspace: { kind: 'directory', scope_id: scopeOther, dir_hash: '8'.repeat(64), display_name: 'Other' },
            last_seq: 1,
            is_running: false,
            pinned: false,
            archived: false,
            created_at_ms: now,
            updated_at_ms: now,
          },
        ],
      })
    })

    vi.spyOn(useAppStore.getState(), 'refreshProjects').mockResolvedValue(undefined)
    await renderNode(<ProjectsView />)
    await flush()

    expect(container!.querySelector('[data-project-open-builtin-ide="proj-fresh"]')).not.toBeNull()
    expect(container!.querySelector('[data-project-open-editor="proj-fresh"]')).not.toBeNull()
    const termBtn = container!.querySelector<HTMLButtonElement>('[data-project-open-terminal="proj-fresh"]')!
    expect(termBtn).not.toBeNull()

    await act(async () => {
      termBtn.click()
    })
    await flush()

    expect(termSpy).toHaveBeenCalledTimes(1)
    expect(termSpy.mock.calls[0][0].scopeId).toBe(scopeZero)
    expect(termSpy.mock.calls[0][0].sessionId).not.toBe('sess-unrelated')
    // External terminal does not force a view jump out of ProjectsView
    expect(useAppStore.getState().activeView).toBe('projects')
  })

  it('Entry Point C (ChatHeader): renders IDE/Editor/Terminal controls when bound with zero data-tauri-drag-region, and hides when unbound', async () => {
    const ws = useAppStore.getState().boundWorkspaces[0]!
    const sid = useAppStore.getState().activeSessionId!
    const bot = useAppStore.getState().bots[0]!

    await renderNode(
      <ChatHeader
        sessionId={sid}
        sessionTitle="Bound Chat"
        isColdStart={false}
        isStreaming={false}
        target={{ kind: 'direct_bot', bot_id: bot.bot_id }}
        targetName={bot.display_name}
        activeBot={bot}
        activeGroup={null}
        activeGroupMembers={[]}
        workspace={ws}
        trustedWorkspaces={[ws]}
        isTauriMode={false}
        openPopover={null}
        onOpenPopoverChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        onPickTarget={() => {}}
      />,
    )
    await flush()

    const ideBtn = container!.querySelector<HTMLButtonElement>('[data-header-open-builtin-ide]')!
    const editorBtn = container!.querySelector<HTMLButtonElement>('[data-header-open-external-editor]')!
    const termBtn = container!.querySelector<HTMLButtonElement>('[data-header-open-terminal]')!
    expect(ideBtn).not.toBeNull()
    expect(editorBtn).not.toBeNull()
    expect(termBtn).not.toBeNull()
    for (const btn of [ideBtn, editorBtn, termBtn]) {
      expect(btn.hasAttribute('data-tauri-drag-region')).toBe(false)
    }

    // Re-render unbound: controls must hide
    await renderNode(
      <ChatHeader
        sessionId={sid}
        sessionTitle="Unbound Chat"
        isColdStart={false}
        isStreaming={false}
        target={{ kind: 'direct_bot', bot_id: bot.bot_id }}
        targetName={bot.display_name}
        activeBot={bot}
        activeGroup={null}
        activeGroupMembers={[]}
        workspace={{ kind: 'unbound' }}
        trustedWorkspaces={[ws]}
        isTauriMode={false}
        openPopover={null}
        onOpenPopoverChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        onPickTarget={() => {}}
      />,
    )
    expect(container!.querySelector('[data-slot="chat-header-ide-controls"]')).toBeNull()
  })

  it('aborts openProjectInBuiltinIde fail-closed if selectSession does not settle on target sessionId', async () => {
    const scopeId = useAppStore.getState().boundWorkspaces[0]!.scope_id
    const loadSpy = vi.fn().mockResolvedValue([])
    const selectSpy = vi.fn(async () => {
      // Simulate selectSession failing or being superseded by another session
      useAppStore.setState({ activeSessionId: 'sess-other-winner' })
    })
    await act(async () => {
      useAppStore.setState({
        activeSessionId: 'sess-initial-different',
        activeView: 'projects',
        sidecarOpen: false,
        sidecarTab: 'browser',
        selectSession: selectSpy,
        loadWorkspaceFiles: loadSpy,
      })
    })
    let opened = true
    await act(async () => {
      opened = await useAppStore.getState().openProjectInBuiltinIde(scopeId)
    })
    expect(opened).toBe(false)
    expect(selectSpy).toHaveBeenCalledTimes(1)
    expect(loadSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().sidecarOpen).toBe(false)
    expect(useAppStore.getState().sidecarTab).toBe('browser')
  })
})

describe('W34A-v3.4.1 R2 Micro-Fixes: Memory IME/Escape & Ecosystem Rescan Race', () => {
  it('ignores IME composing Enter in GlobalProjectMemoryPanel and cancels inline edit on Escape without closing GlobalSettingsDialog', async () => {
    await act(async () => {
      await useAppStore.getState().upsertMemory({ kind: 'user_preference' }, 'preference', 'Keep Rust minimal', false)
      useAppStore.getState().openSettingsOnTab('storage')
    })

    await renderNode(<GlobalSettingsDialog />)
    await flush()

    expect(document.querySelector('[data-slot="global-settings-dialog"]')).not.toBeNull()
    const addInput = document.querySelector<HTMLInputElement>('[data-memory-add-input]')!
    const beforeCount = useAppStore.getState().memories.length

    // IME composing Enter on add-memory input must NOT submit
    await act(async () => {
      setInputVal(addInput, '中文候选词')
      const ev = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })
      Object.defineProperty(ev, 'isComposing', { value: true })
      addInput.dispatchEvent(ev)
    })
    await flush()
    expect(useAppStore.getState().memories.length).toBe(beforeCount)

    // Enter inline edit mode on existing memory
    const targetMem = useAppStore.getState().memories.find((m) => m.content === 'Keep Rust minimal')!
    await act(async () => {
      document.querySelector<HTMLButtonElement>(`[data-memory-edit-btn="${targetMem.memory_id}"]`)!.click()
    })
    const editInput = document.querySelector<HTMLInputElement>(`[data-memory-edit-input="${targetMem.memory_id}"]`)!
    expect(editInput).not.toBeNull()

    // IME composing Enter on inline-edit input must NOT save
    await act(async () => {
      setInputVal(editInput, '候选编辑')
      const ev = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })
      Object.defineProperty(ev, 'isComposing', { value: true })
      editInput.dispatchEvent(ev)
    })
    await flush()
    expect(document.querySelector(`[data-memory-edit-input="${targetMem.memory_id}"]`)).not.toBeNull()

    // Escape while inline-editing exits inline edit WITHOUT closing GlobalSettingsDialog
    await act(async () => {
      editInput.focus()
      editInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    await flush()
    expect(document.querySelector(`[data-memory-edit-input="${targetMem.memory_id}"]`)).toBeNull()
    expect(useAppStore.getState().settingsOpen).toBe(true)
    expect(document.querySelector('[data-slot="global-settings-dialog"]')).not.toBeNull()
  })

  it('discards late handleRescan response when EcosystemImportPanel closes while scan is in flight', async () => {
    const origQuery = demo.query.bind(demo)
    let callCount = 0
    let resolveLateRescan!: (val: QueryResponse) => void

    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'scan_ecosystem_configs') {
        callCount += 1
        if (callCount === 2) {
          return new Promise<QueryResponse>((resolve) => {
            resolveLateRescan = resolve
          })
        }
      }
      return origQuery(req)
    })

    await act(async () => {
      useAppStore.getState().setEcosystemImportOpen(true)
    })
    await renderNode(<EcosystemImportPanel />)
    await flush()

    const initialCount = useAppStore.getState().ecosystemItems.length
    expect(initialCount).toBeGreaterThan(0)

    // Trigger rescan, then close dialog before rescan resolves
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-ecosystem-rescan-btn]')!.click()
    })
    await act(async () => {
      useAppStore.getState().setEcosystemImportOpen(false)
    })
    await flush()

    // Resolve stale rescan with a sentinel item; must be discarded completely
    await act(async () => {
      resolveLateRescan({
        op: 'ecosystem_scan_result',
        items: [{ item_id: 'stale-item-should-be-ignored', source: 'cursor', kind: 'skill', name: 'stale-skill', diff_status: 'new', redacted_secret_keys: [], summary: 'Stale late response' }],
        ai_conflict_hint: null,
        scanned_at_ms: Date.now(),
      })
      await Promise.resolve()
    })
    await flush()

    expect(useAppStore.getState().ecosystemItems.some((i) => i.item_id === 'stale-item-should-be-ignored')).toBe(false)
    expect(useAppStore.getState().ecosystemScanning).toBe(false)
  })
})
