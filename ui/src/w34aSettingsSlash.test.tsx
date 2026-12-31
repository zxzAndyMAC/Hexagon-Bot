// Wave 3.4A Regression Tests: Storage & Memory, Keyless Backup, Audit Log, Lazy Notices,
// External Ecosystem Import, and Composer Slash Command Popover.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { QueryResponse } from '@hexagon/protocol-ts'
import i18n from './i18n'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import { TooltipProvider } from './components/ui/tooltip'
import { StorageMemoryPanel } from './components/settings/StorageMemoryPanel'
import { ConfigBackupPanel } from './components/settings/ConfigBackupPanel'
import { AuditLogPanel } from './components/settings/AuditLogPanel'
import { AboutLicensesPanel } from './components/settings/AboutLicensesPanel'
import { EcosystemImportPanel } from './components/settings/EcosystemImportPanel'
import { ProjectsView } from './components/views/ProjectsView'
import { ChatComposer } from './components/chat/ChatComposer'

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
  })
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

describe('W34A Pillar 3: Storage, Dual-Layer Memory & Keyless Config Backup', () => {
  it('excludes Database from CleanStorage targets, deletes/undoes memory, and previews/imports keyless config backup', async () => {
    const cmdSpy = vi.spyOn(demo, 'command')
    await renderNode(<StorageMemoryPanel />)
    await flush()

    // Database row shows Core ledger protected label and has NO clean button
    const dbRow = container!.querySelector('[data-storage-bucket="database"]')!
    expect(dbRow.querySelector('[data-storage-db-protected]')).not.toBeNull()
    expect(dbRow.querySelector('[data-storage-clean-bucket="database"]')).toBeNull()

    // Clean Safe Cache NEVER passes any database target
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-storage-clean-all-btn]')!.click()
    })
    await flush()
    const cleanCall = cmdSpy.mock.calls.find(([req]) => req.op === 'clean_storage')
    expect(cleanCall).toBeDefined()
    if (cleanCall && cleanCall[0].op === 'clean_storage') {
      expect((cleanCall[0].targets as string[]).includes('database')).toBe(false)
    }

    // Add a global memory, delete it, then undo delete
    const memInput = container!.querySelector<HTMLInputElement>('[data-memory-add-input]')!
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
      setter.call(memInput, 'Always prefer strict TypeScript')
      memInput.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-memory-add-btn]')!.click()
    })
    await flush()
    const added = useAppStore.getState().memories.find((m) => m.content === 'Always prefer strict TypeScript')
    expect(added).toBeDefined()

    await act(async () => {
      container!.querySelector<HTMLButtonElement>(`[data-memory-delete-btn="${added!.memory_id}"]`)!.click()
    })
    await flush()
    expect(useAppStore.getState().memories.some((m) => m.memory_id === added!.memory_id)).toBe(false)

    await act(async () => {
      await useAppStore.getState().undoDeleteMemory(added!.memory_id)
    })
    expect(useAppStore.getState().memories.some((m) => m.memory_id === added!.memory_id)).toBe(true)

    // Keyless Config Backup export -> toggle import -> preview -> confirm
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-backup-export-btn]')!.click()
    })
    await flush()
    const exported = useAppStore.getState().configBackupExport
    expect(exported?.secret_fields_omitted).toBe(true)

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-backup-toggle-import-btn]')!.click()
    })
    const payloadTa = container!.querySelector<HTMLTextAreaElement>('[data-backup-payload-input]')!
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!
      setter.call(payloadTa, exported!.payload_json)
      payloadTa.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-backup-preview-btn]')!.click()
    })
    await flush()
    expect(container!.querySelector('[data-slot="backup-import-preview"]')).not.toBeNull()

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-backup-confirm-import-btn]')!.click()
    })
    await flush()
    expect(useAppStore.getState().configBackupPreview).toBeNull()
  })

  it('discards stale slow preview after payload edit and routes mismatched applyConfigBackupImport fail-closed via nativeCommand', async () => {
    const origQuery = demo.query.bind(demo)
    let resolveSlowPreview!: (val: QueryResponse) => void
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'preview_config_backup_import') {
        return new Promise<QueryResponse>((resolve) => {
          resolveSlowPreview = resolve
        })
      }
      return origQuery(req)
    })
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    await renderNode(<ConfigBackupPanel />)
    await flush()

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-backup-toggle-import-btn]')!.click()
    })
    const payloadTa = container!.querySelector<HTMLTextAreaElement>('[data-backup-payload-input]')!
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!
    await act(async () => {
      setter.call(payloadTa, '{"version":1,"bots":[]}')
      payloadTa.dispatchEvent(new Event('input', { bubbles: true }))
    })

    // Start slow preview, then edit payload before slow preview resolves
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-backup-preview-btn]')!.click()
    })
    await act(async () => {
      setter.call(payloadTa, '{"version":1,"bots":[{"id":"tampered"}]}')
      payloadTa.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => {
      resolveSlowPreview({
        op: 'config_backup_preview',
        preview: {
          valid: true,
          settings_changes: 0,
          bots_added: 0,
          groups_added: 0,
          chains_added: 0,
          services_added: 0,
          requires_host_approval: false,
          warnings: [],
        },
      })
      await Promise.resolve()
    })
    await flush()

    expect(useAppStore.getState().configBackupPreview).toBeNull()
    const confirmBtn = container!.querySelector<HTMLButtonElement>('[data-backup-confirm-import-btn]')!
    expect(confirmBtn.getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      confirmBtn.click()
    })
    expect(nativeSpy).not.toHaveBeenCalled()

    // Calling applyConfigBackupImport with mismatched payload must fail-closed through nativeCommand
    await act(async () => {
      await useAppStore.getState().applyConfigBackupImport('{"version":1,"bots":[{"id":"tampered"}]}', 'merge')
    })
    expect(nativeSpy).toHaveBeenCalledWith(
      expect.objectContaining({ op: 'apply_config_backup_import', mode: 'merge' }),
    )
  })
})

describe('W34A Pillar 3: Audit Timeline & Lazy Open Source Notices', () => {
  it('filters audit entries by category and supports cursor pagination', async () => {
    const querySpy = vi.spyOn(demo, 'query')
    await renderNode(<AuditLogPanel />)
    await flush()
    expect(container!.querySelectorAll('[data-audit-entry]').length).toBeGreaterThan(0)

    // Filter to Guardian category
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-audit-filter="guardian_review"]')!.click()
    })
    await flush()
    const filteredEntries = useAppStore.getState().auditEntries
    expect(filteredEntries.length).toBeGreaterThan(0)
    expect(filteredEntries.every((e) => e.category === 'guardian_review')).toBe(true)

    // Verify cursor pagination uses before_ms when loading page 2
    await act(async () => {
      await useAppStore.getState().loadAuditLog({ filter: {}, append: false, limit: 2 })
    })
    expect(useAppStore.getState().auditHasMore).toBe(true)
    const nextCursor = useAppStore.getState().auditNextBeforeMs
    expect(nextCursor).not.toBeNull()

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-audit-load-more-btn]')!.click()
    })
    await flush()
    const pagedCall = querySpy.mock.calls.find(
      ([req]) => req.op === 'query_audit_log' && req.before_ms === nextCursor,
    )
    expect(pagedCall).toBeDefined()
  })

  it('NEVER calls readThirdPartyNotices on mount and loads ONLY when dialog is opened', async () => {
    const noticesSpy = vi.spyOn(demo, 'readThirdPartyNotices')
    await renderNode(<AboutLicensesPanel />)
    await flush()
    expect(noticesSpy).not.toHaveBeenCalled()
    expect(demo.w34a.noticesReadCount).toBe(0)

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-open-notices-btn]')!.click()
    })
    await flush()
    expect(noticesSpy).toHaveBeenCalledTimes(1)
    expect(document.querySelector('[data-slot="third-party-notices-dialog"]')).not.toBeNull()
    expect(document.querySelector('[data-slot="third-party-notices-dialog"]')?.textContent).toContain('ring')
  })
})

describe('W34A Pillar 3: Ecosystem Import & Composer Slash Command Popover', () => {
  it('scans external ecosystems read-only, displays secret placeholder lock notice, and summarizes import', async () => {
    await act(async () => {
      useAppStore.setState({ ecosystemImportOpen: true })
    })
    await renderNode(<EcosystemImportPanel />)
    await flush()

    expect(document.querySelector('[data-ecosystem-step="1"]')).not.toBeNull()
    expect(document.querySelector('[data-ecosystem-source="claude_code"]')).not.toBeNull()
    expect(document.querySelector('[data-ecosystem-source="codex"]')).not.toBeNull()
    expect(document.querySelector('[data-ecosystem-source="cursor"]')).not.toBeNull()

    // Proceed to Step 2 diff checklist
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-ecosystem-next-btn]')!.click()
    })
    await flush()
    expect(document.querySelector('[data-ecosystem-step="2"]')).not.toBeNull()
    expect(document.querySelector('[data-ecosystem-secret-notice="eco-claude-mcp-linear"]')).not.toBeNull()

    // Apply selected items -> Step 3 summary
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-ecosystem-apply-btn]')!.click()
    })
    await flush()
    expect(document.querySelector('[data-ecosystem-step="3"]')).not.toBeNull()
    expect(document.querySelector('[data-ecosystem-summary-text]')?.textContent).toContain('Imported')
    expect(document.querySelector('[data-ecosystem-pending-keychain]')?.textContent).toContain('LINEAR_API_KEY')

    // Closing via Step 3 Done and reopening MUST reset cleanly back to Step 1
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-ecosystem-done-btn]')!.click()
    })
    await flush()
    expect(useAppStore.getState().ecosystemImportOpen).toBe(false)

    await act(async () => {
      useAppStore.getState().setEcosystemImportOpen(true)
    })
    await flush()
    expect(document.querySelector('[data-ecosystem-step="1"]')).not.toBeNull()
    expect(document.querySelector('[data-ecosystem-step="3"]')).toBeNull()
  })

  it('renders ProjectsView 1-click IDE/editor/terminal buttons even with 0 active sessions and auto-binds a fresh session without passing unrelated activeSessionId', async () => {
    const scopeA = `dir-${'a'.repeat(64)}`
    const scopeB = `dir-${'b'.repeat(64)}`
    const now = Date.now()
    const editorSpy = vi.spyOn(demo, 'openInEditor')
    await act(async () => {
      useAppStore.setState({
        activeSessionId: 'sess-other',
        boundWorkspaces: [
          { kind: 'directory', scope_id: scopeA, dir_hash: 'a'.repeat(64), display_name: 'OrphanRepo' },
        ],
        projects: [
          {
            project_id: 'proj-orphan',
            display_name: 'OrphanRepo',
            kind: 'plain_folder',
            workspace: { kind: 'directory', scope_id: scopeA, dir_hash: 'a'.repeat(64), display_name: 'OrphanRepo' },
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
            session_id: 'sess-other',
            host_id: { kind: 'local_host' },
            title: 'Other workspace chat',
            target: { kind: 'direct_bot', bot_id: 'bot-architect' },
            workspace: { kind: 'directory', scope_id: scopeB, dir_hash: 'b'.repeat(64), display_name: 'OtherRepo' },
            last_seq: 1,
            is_running: false,
            permission_mode: 'controlled_approval',
            pinned: false,
            archived: false,
            updated_at_ms: now,
            created_at_ms: now,
          },
          {
            session_id: 'sess-archived-match',
            host_id: { kind: 'local_host' },
            title: 'Archived matching chat',
            target: { kind: 'direct_bot', bot_id: 'bot-architect' },
            workspace: { kind: 'directory', scope_id: scopeA, dir_hash: 'a'.repeat(64), display_name: 'OrphanRepo' },
            last_seq: 1,
            is_running: false,
            permission_mode: 'controlled_approval',
            pinned: false,
            archived: true,
            updated_at_ms: now,
            created_at_ms: now,
          },
        ],
      })
    })
    vi.spyOn(useAppStore.getState(), 'refreshProjects').mockResolvedValue(undefined)
    await renderNode(<ProjectsView />)
    await flush()

    expect(container!.querySelector('[data-project-card="proj-orphan"]')).not.toBeNull()
    expect(container!.querySelector('[data-project-open-builtin-ide="proj-orphan"]')).not.toBeNull()
    const editorBtn = container!.querySelector<HTMLButtonElement>('[data-project-open-editor="proj-orphan"]')!
    expect(editorBtn).not.toBeNull()
    expect(container!.querySelector('[data-project-open-terminal="proj-orphan"]')).not.toBeNull()

    await act(async () => {
      editorBtn.click()
    })
    await flush()

    expect(editorSpy).toHaveBeenCalledTimes(1)
    const callArg = editorSpy.mock.calls[0][0]
    expect(callArg.scopeId).toBe(scopeA)
    expect(callArg.sessionId).not.toBe('sess-other')
    expect(callArg.sessionId).not.toBe('sess-archived-match')
  })

  it('opens ComposerSlashPopover on /, groups Built-in vs Custom, navigates via keyboard, and preserves existing body text on expand', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const taRef = { current: null as HTMLTextAreaElement | null }

    await renderNode(
      <ChatComposer
        sessionId={sid}
        mac={true}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={null}
        activeGroupMembers={[]}
        activeBackend={null}
        activeModel="claude-sonnet-4"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={taRef}
        onOpenFilePicker={() => {}}
        onSend={async () => {}}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )
    await flush()

    const ta = container!.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    // Type existing body text followed by /rev to trigger slash popover
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!
      setter.call(ta, 'Keep my existing body note /')
      ta.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await flush()

    const popover = container!.querySelector('[data-slot="slash-command-popover"]')!
    expect(popover).not.toBeNull()
    expect(popover.querySelector('[data-slash-group="builtin"]')).not.toBeNull()
    expect(popover.querySelector('[data-slash-group="custom"]')).not.toBeNull()

    // Filter to /review and confirm via Enter key
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!
      setter.call(ta, 'Keep my existing body note /rev')
      ta.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await flush()
    expect(container!.querySelector('[data-slash-option="/review"]')).not.toBeNull()

    await act(async () => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    await flush()

    const updatedDraft = useAppStore.getState().draftsBySession[sid] ?? ''
    expect(updatedDraft).toContain('Keep my existing body note')
    expect(updatedDraft).toContain('[/review]')
  })

  it('discards stale expandSlashCommand result when switching sessions while awaiting', async () => {
    const sid1 = useAppStore.getState().activeSessionId!
    const sid2 = 'sess-switched-target'
    const taRef = { current: null as HTMLTextAreaElement | null }

    let resolveExpand!: (text: string | null) => void
    const expandSpy = vi.fn(
      () =>
        new Promise<string | null>((resolve) => {
          resolveExpand = resolve
        }),
    )
    await act(async () => {
      useAppStore.setState({
        expandSlashCommand: expandSpy,
        draftsBySession: { ...useAppStore.getState().draftsBySession, [sid1]: '', [sid2]: 'Target session draft' },
      })
    })

    await renderNode(
      <ChatComposer
        sessionId={sid1}
        mac={true}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={null}
        activeGroupMembers={[]}
        activeBackend={null}
        activeModel="claude-sonnet-4"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={taRef}
        onOpenFilePicker={() => {}}
        onSend={async () => {}}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )
    await flush()

    const ta = container!.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!
      setter.call(ta, '/rev')
      ta.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await flush()

    // Trigger slash command expansion, then switch activeSessionId before expansion resolves
    await act(async () => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
      useAppStore.setState({ activeSessionId: sid2 })
    })
    expect(expandSpy).toHaveBeenCalledTimes(1)

    await act(async () => {
      resolveExpand('STALE EXPANDED PAYLOAD')
      await Promise.resolve()
    })
    await flush()

    expect(useAppStore.getState().draftsBySession[sid2]).toBe('Target session draft')
    expect(useAppStore.getState().draftsBySession[sid1]).toBe('/rev')
  })
})
