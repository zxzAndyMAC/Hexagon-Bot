// Wave 3 Production UI, Honest Projection, D29–D39 & R3 Regression Tests.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { BackendUpdatePlan, CommandRequest } from '@hexagon/protocol-ts'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import { ProtocolErrorException, type HexClient } from './transport/client'
import { TooltipProvider } from './components/ui/tooltip'
import { ModelProvidersTab } from './components/settings/ModelProvidersTab'
import { GeneralSettingsTab } from './components/settings/GeneralSettingsTab'
import { EnginesToolbarAndUpdates } from './components/views/EnginesToolbarAndUpdates'
import { BrowserCuaSidecar } from './components/views/BrowserCuaSidecar'
import { SelectableOptionCard } from './components/ui/SelectableOptionCard'
import { GroupAvatar } from './components/ui/GroupAvatar'
import { processIncomingAttachments, collectFromFolderFileList } from './lib/attachments'
import {
  createTrackedObjectUrl,
  revokeTrackedObjectUrl,
  revokeAllTrackedObjectUrls,
  getTrackedObjectUrlCount,
} from './lib/objectUrlRegistry'
import '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

function makeHost(): { host: HTMLDivElement; root: Root } {
  const host = document.createElement('div')
  document.body.appendChild(host)
  return { host, root: createRoot(host) }
}

function wrapDemoClient(demo: DemoTransport, overrides: Partial<HexClient>): HexClient {
  return Object.assign(Object.create(Object.getPrototypeOf(demo)) as DemoTransport, demo, overrides)
}

describe('Wave 3 Production UI & Honest Projection Invariants', () => {
  let host: HTMLDivElement | null = null
  let root: Root | null = null

  beforeEach(async () => {
    const demo = new DemoTransport()
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })

  afterEach(async () => {
    if (root) {
      await act(async () => root!.unmount())
      root = null
    }
    host?.remove()
    host = null
    revokeAllTrackedObjectUrls()
  })

  it('#233 Honest Service Projection: LocalNoKey+Untested !== Ready; Stored+Untested shows Configured · Unverified', async () => {
    const mounted = makeHost()
    host = mounted.host
    root = mounted.root

    const demo = new DemoTransport()
    const seededServices = [
      {
        id: 'svc-ollama',
        rev: 1,
        preset_id: 'ollama',
        brand_key: 'ollama',
        name: 'Ollama Local',
        protocol: 'open_ai_chat' as const,
        endpoint_display: 'http://127.0.0.1:11434/v1',
        enabled: true,
        key_state: { kind: 'local_no_key' as const },
        test_state: { kind: 'untested' as const },
        model_count: 0,
        is_background_utility: false,
      },
      {
        id: 'svc-openai',
        rev: 1,
        preset_id: 'openai',
        brand_key: 'openai',
        name: 'OpenAI Direct',
        protocol: 'open_ai_responses' as const,
        endpoint_display: 'https://api.openai.com/v1',
        enabled: true,
        key_state: { kind: 'stored' as const, fingerprint_redacted: 'sk-…42' },
        test_state: { kind: 'untested' as const },
        model_count: 0,
        is_background_utility: false,
      },
    ]

    await useAppStore.getState().setClient(
      wrapDemoClient(demo, {
        query: async (req) => {
          if (req.op === 'list_services') {
            return { op: 'service_list', services: seededServices }
          }
          return demo.query(req)
        },
      }),
    )
    useAppStore.setState({ services: seededServices })

    await act(async () => {
      root!.render(<ModelProvidersTab />)
    })

    const ollamaCard = host.querySelector('[data-service-card="svc-ollama"]')!
    expect(ollamaCard).not.toBeNull()
    expect(ollamaCard.getAttribute('data-service-status')).toBe('local_pending_first_send')
    expect(ollamaCard.querySelector('[data-service-status-badge]')!.textContent).not.toContain('Ready')

    const openaiCard = host.querySelector('[data-service-card="svc-openai"]')!
    expect(openaiCard).not.toBeNull()
    expect(openaiCard.getAttribute('data-service-status')).toBe('configured_unverified')
  })

  it('#232 e2697: updateBotSettings omits default_workspace_id when untouched; removeProject never calls unbind_workspace', async () => {
    const demo = new DemoTransport()
    const sentOps: CommandRequest[] = []
    await useAppStore.getState().setClient(
      wrapDemoClient(demo, {
        command: async (cmd) => {
          sentOps.push(cmd)
          return demo.command(cmd)
        },
      }),
    )
    await useAppStore.getState().bootstrap()

    const bot = useAppStore.getState().bots[0]!
    await useAppStore.getState().updateBotSettings(bot, { display_name: `${bot.display_name} v2` })
    const upsertCmd = sentOps.find((c) => c.op === 'upsert_bot')
    expect(upsertCmd).toBeDefined()
    expect('default_workspace_id' in upsertCmd!).toBe(false)

    await useAppStore.getState().refreshProjects()
    const proj = useAppStore.getState().projects[0]
    if (proj) {
      sentOps.length = 0
      await useAppStore.getState().removeProject(proj.project_id, proj.rev)
      expect(sentOps.some((c) => c.op === 'remove_project')).toBe(true)
      expect(sentOps.some((c) => c.op === 'unbind_workspace')).toBe(false)
    }
  })

  it('D29 IDE WriteWorkspaceFile sends session_id + scope_id + expected_sha256 and preserves local draft on Conflict', async () => {
    const demo = new DemoTransport()
    const capturedWrites: CommandRequest[] = []
    await useAppStore.getState().setClient(
      wrapDemoClient(demo, {
        command: async (cmd) => {
          if (cmd.op === 'write_workspace_file') {
            capturedWrites.push(cmd)
            throw new ProtocolErrorException({
              code: 'conflict',
              message: 'File changed on disk',
              details: null,
              retryable: true,
              recovery_action: { kind: 'none' },
            })
          }
          return demo.command(cmd)
        },
      }),
    )
    await useAppStore.getState().bootstrap()

    const demoSession = useAppStore.getState().sessions.find((s) => s.workspace.kind !== 'unbound')!
    const sessionId = demoSession.session_id
    const scopeId = demoSession.workspace.kind !== 'unbound' ? demoSession.workspace.scope_id : ''
    const files = await useAppStore.getState().loadWorkspaceFiles(sessionId, scopeId)
    const firstFile = files.find((f) => !f.is_dir)?.rel_path ?? 'README.md'

    const opened = await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, firstFile)
    expect(opened).toBe(true)

    const localEdit = '// user unsaved local edit\nfn main() {}\n'
    useAppStore.getState().updateIdeDraft(firstFile, localEdit)
    const saveStatus = await useAppStore.getState().saveWorkspaceFile(sessionId, scopeId, firstFile)

    expect(saveStatus).toBe('conflict')
    expect(capturedWrites).toHaveLength(1)
    const writeCmd = capturedWrites[0]
    if (writeCmd.op === 'write_workspace_file') {
      expect(writeCmd.session_id).toBe(sessionId)
      expect(writeCmd.scope_id).toBe(scopeId)
      expect(writeCmd.expected_sha256).toBeTruthy()
    }
    expect(useAppStore.getState().ideDraftsByPath[firstFile]).toBe(localEdit)
    expect(useAppStore.getState().ideConflictByPath[firstFile]).toBeTruthy()
  })

  it('attaches ReplyReference on sendMessage and clears Quick Reply state afterwards', async () => {
    const demo = new DemoTransport()
    const sent: CommandRequest[] = []
    await useAppStore.getState().setClient(
      wrapDemoClient(demo, {
        command: async (cmd) => {
          sent.push(cmd)
          return demo.command(cmd)
        },
      }),
    )
    await useAppStore.getState().bootstrap()

    const sid = useAppStore.getState().activeSessionId!
    useAppStore.getState().setReplyTo(sid, {
      target_session_id: sid,
      target_seq: 2,
      author_display: 'Architect',
      excerpt: 'Let us verify the IPC boundary',
    })
    await useAppStore.getState().sendMessage(sid, 'Agreed, let us test it.')

    const sendCmd = sent.find((c) => c.op === 'send_message')
    expect(sendCmd).toBeDefined()
    if (sendCmd && sendCmd.op === 'send_message') {
      expect(sendCmd.reply_to?.target_seq).toBe(2)
      expect(sendCmd.reply_to?.author_display).toBe('Architect')
    }
    expect(useAppStore.getState().replyToBySession[sid]).toBeNull()
  })

  it('R3 Browser about:blank gentle press-Enter prompt shows without auto-navigating', async () => {
    const mounted = makeHost()
    host = mounted.host
    root = mounted.root

    const demo = new DemoTransport()
    const navSpy = vi.fn(demo.command.bind(demo))
    await useAppStore.getState().setClient(wrapDemoClient(demo, { command: navSpy }))
    await useAppStore.getState().bootstrap()
    navSpy.mockClear()

    const sid = useAppStore.getState().activeSessionId!
    useAppStore.setState({
      browserSessionId: sid,
      browserLifecycle: 'ready',
      browserUrl: 'https://hexagon.local/docs',
      browserFrame: null,
      browserFrameBlobUrl: null,
    })

    await act(async () => {
      root!.render(
        <TooltipProvider>
          <BrowserCuaSidecar />
        </TooltipProvider>,
      )
      await Promise.resolve()
      await Promise.resolve()
    })

    await act(async () => {
      useAppStore.setState({ browserLifecycle: 'ready', browserUrl: 'about:blank', browserFrame: null })
    })

    const hint = host.querySelector('[data-browser-about-blank-hint]')
    expect(hint).not.toBeNull()
    expect(hint!.querySelector('[data-browser-load-current-btn]')).not.toBeNull()
    // MUST NOT auto-navigate! (open_browser_session on mount is expected; navigate_browser must be 0)
    expect(navSpy.mock.calls.filter((c) => c[0].op === 'navigate_browser')).toHaveLength(0)
  })

  it('D37/D39 SelectableOptionCard + GroupAvatar 2x2 mosaic + BackendUpdatePlan runnable=false + CLI unavailable', async () => {
    const mounted = makeHost()
    host = mounted.host
    root = mounted.root

    const demo = new DemoTransport()
    await useAppStore.getState().setClient(
      wrapDemoClient(demo, {
        cliStatus: async () => ({ status: 'unavailable' }),
      }),
    )
    await useAppStore.getState().bootstrap()

    const plan: BackendUpdatePlan = {
      plan_id: 'plan-manual',
      backend_id: 'codex-acp',
      from_version: '0.1.0',
      target_version: '0.2.0',
      channel: 'stable',
      install_path_kind: 'homebrew',
      expected_pin: 'd'.repeat(64),
      display_command: 'brew upgrade codex',
      rollback_hint: 'Managed by Homebrew — upgrade manually.',
      runnable: false,
      expires_at_ms: Date.now() + 60_000,
    }

    useAppStore.setState({
      cliStatus: 'unavailable',
      backendUpdates: [
        {
          backend_id: 'codex-acp',
          installed_version: '0.1.0',
          latest_version: '0.2.0',
          channel: 'stable',
          status: 'update_available',
          install_path_kind: 'homebrew',
          release_summary_lines: [],
          checked_at_ms: Date.now(),
        },
      ],
      backendUpdatePlans: { 'codex-acp': plan },
    })

    await act(async () => {
      root!.render(
        <TooltipProvider>
          <div>
            <SelectableOptionCard selected onClick={() => {}} title="Selected Option" data-test-card="sel" />
            <GroupAvatar
              name="Core Team"
              members={[
                { id: 'b1', name: 'Alice' },
                { id: 'b2', name: 'Bob' },
                { id: 'b3', name: 'Cara' },
                { id: 'b4', name: 'Dan' },
              ]}
            />
            <EnginesToolbarAndUpdates backends={useAppStore.getState().backends} searchQuery="" onSearchChange={() => {}} />
            <GeneralSettingsTab />
          </div>
        </TooltipProvider>,
      )
    })

    const card = host.querySelector('[data-test-card="sel"]')!
    expect(card.className).toContain('border-[var(--accent)]')
    expect(card.className).not.toMatch(/\b(ring-accent|border-accent|bg-accent)\b/)

    const grpAvatar = host.querySelector('[data-slot="group-avatar"]')!
    expect(grpAvatar).not.toBeNull()
    expect(grpAvatar.textContent).toContain('A')
    expect(grpAvatar.textContent).toContain('B')

    expect(host.querySelector('[data-confirm-backend-update="codex-acp"]')).toBeNull()
    expect(host.querySelector('[data-plan-manual-only="codex-acp"]')).not.toBeNull()

    const cliBtn = host.querySelector<HTMLButtonElement>('[data-install-cli-btn]')!
    expect(cliBtn.getAttribute('aria-disabled')).toBe('true')
  })

  it('D38 attachments dedup, noise filtering, 500-file truncation, and ObjectURL cleanup', async () => {
    const f1 = new File(['hello world'], 'notes.md', { type: 'text/markdown' })
    const f1Dup = new File(['hello world'], 'notes.md', { type: 'text/markdown' })
    const empty = new File([''], 'empty.txt', { type: 'text/plain' })

    const res1 = await processIncomingAttachments(
      [
        { kind: 'file', file: f1 },
        { kind: 'file', file: f1Dup },
        { kind: 'file', file: empty },
      ],
      [],
      'files',
      'truncated',
    )
    expect(res1.accepted).toHaveLength(1)
    expect(res1.skipped.map((s) => s.reason)).toEqual(['duplicate', 'empty_file'])

    const folderFiles: File[] = []
    for (let i = 0; i < 505; i += 1) {
      const f = new File(['x'], `file-${i}.ts`, { type: 'text/plain' })
      Object.defineProperty(f, 'webkitRelativePath', { value: `myrepo/src/file-${i}.ts` })
      folderFiles.push(f)
    }
    const noiseFile = new File(['x'], 'index.js', { type: 'text/plain' })
    Object.defineProperty(noiseFile, 'webkitRelativePath', { value: 'myrepo/node_modules/pkg/index.js' })
    folderFiles.push(noiseFile)

    const folderCandidates = collectFromFolderFileList(folderFiles)
    expect(folderCandidates).toHaveLength(1)
    expect(folderCandidates[0].kind).toBe('folder')
    if (folderCandidates[0].kind === 'folder') {
      expect(folderCandidates[0].fileCount).toBe(500)
      expect(folderCandidates[0].truncated).toBe(true)
      expect(folderCandidates[0].filteredNoiseCount).toBe(1)
    }

    const createSpy = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:https://hexagon.local/test-1')
    const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})
    const tracked = createTrackedObjectUrl(new Blob(['hi']))
    expect(getTrackedObjectUrlCount()).toBe(1)
    revokeTrackedObjectUrl(tracked)
    expect(revokeSpy).toHaveBeenCalledWith('blob:https://hexagon.local/test-1')
    expect(getTrackedObjectUrlCount()).toBe(0)
    createSpy.mockRestore()
    revokeSpy.mockRestore()
  })
})
