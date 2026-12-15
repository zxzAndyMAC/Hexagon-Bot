// W32A-UI-WIRE Settings, System Permissions, General Guardrails & Composer Queue Tests:
// - SystemPermissionsTab (6 macOS permissions from Row[], request/open, shell PATH summary with 0 raw PATH leak, notification prefs)
// - GeneralSettingsTab (0 proxy UI, USD <-> micro-USD guardrails, 1..=200 steps, launch_at_login native route + re-read on error with 0 resend, preferred_editor/terminal Set/Clear)
// - Composer Queue (queue while streaming, auto-relay on turn_completed, Edit/Delete, Interrupt & Steer, localStorage draft persistence, ArrowUp/ArrowDown history, Stash/Restore)
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { App } from '@/App'
import { ToastHost } from '@/components/ToastHost'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException } from '@/transport/client'
import { readPersistedDrafts } from '@/stores/composerQueueSlice'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let demo: DemoTransport

async function mountApp() {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(
      <TooltipProvider delayDuration={0}>
        <App autoBootstrap={false} macOverride={false} />
        <ToastHost />
      </TooltipProvider>,
    )
  })
  return host
}

async function flush() {
  await act(async () => {
    await new Promise((r) => setTimeout(r, 25))
  })
}

function setInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
  el.dispatchEvent(new Event('change', { bubbles: true }))
}

beforeEach(() => {
  localStorage.clear()
})

afterEach(async () => {
  await act(async () => {
    useAppStore.setState({ settingsOpen: false, commandPaletteOpen: false })
  })
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  if (host) {
    host.remove()
    host = null
  }
  document.body.innerHTML = ''
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    confirmReq: null,
    sidecarOpen: false,
    settingsOpen: false,
    settingsActiveTab: 'diagnostics',
    activeView: 'chat',
    queuedMessagesBySession: {},
    stashedDraftBySession: {},
    promptHistoryBySession: {},
    liveTurns: {},
  })
})

describe('W32A-UI-WIRE: SystemPermissionsTab & GeneralSettingsTab (Zero Proxy UI + Privileged Routing)', () => {
  it('renders all 6 macOS permissions, requests/opens settings, displays shell PATH directory count without leaking raw PATH, and syncs notification context', async () => {
    await mountApp()
    await act(async () => {
      useAppStore.getState().openSettingsOnTab('permissions')
    })
    await flush()

    const tab = document.querySelector('[data-slot="system-permissions-tab"]')!
    expect(tab).not.toBeNull()
    for (const kind of ['accessibility', 'screen_recording', 'microphone', 'notifications', 'automation', 'camera']) {
      expect(tab.querySelector(`[data-permission-row="${kind}"]`)).not.toBeNull()
    }

    // Requesting a not_determined permission updates status cleanly
    const reqSpy = vi.spyOn(demo, 'requestSystemPermission')
    await act(async () => {
      tab.querySelector<HTMLButtonElement>('[data-permission-request-btn="microphone"]')!.click()
    })
    await flush()
    expect(reqSpy).toHaveBeenCalledWith('microphone')
    expect(tab.querySelector('[data-permission-row="microphone"]')?.getAttribute('data-permission-status')).toBe('granted')

    // Shell PATH summary shows status + directory count, NEVER raw /usr/bin paths
    expect(tab.querySelector('[data-shell-path-status="loaded"]')).not.toBeNull()
    expect(tab.querySelector('[data-shell-path-dir-count]')?.textContent).toBe('8')
    expect(tab.textContent).not.toContain('/usr/local/bin')

    // Notification mute toggle updates hex_notification_context cleanly with non-null booleans
    await act(async () => {
      await useAppStore.getState().updateNotificationPrefs({ muteTurn: true })
    })
    await flush()
    expect(demo.w3.lastNotificationContext.muteTurn).toBe(true)
    expect(demo.w3.lastNotificationContext.muteNeedsYou).toBe(false)
  })

  it('renders GeneralSettingsTab with ZERO proxy UI, routes launch_at_login via nativeCommand, and re-reads GetAppSettings on error with ZERO auto-resend', async () => {
    await mountApp()
    await act(async () => {
      useAppStore.getState().openSettingsOnTab('general')
    })
    await flush()

    const tab = document.querySelector('[data-slot="general-settings-tab"]')!
    expect(tab).not.toBeNull()
    // D41-1 redline: zero proxy settings anywhere in Settings
    expect(tab.textContent?.toLowerCase()).not.toMatch(/\b(http proxy|socks5|proxy url|no_proxy)\b/)

    const nativeSpy = vi.spyOn(demo, 'nativeCommand')
    const querySpy = vi.spyOn(demo, 'query')

    // Explicit launch_at_login (true) routes via nativeCommand
    await act(async () => {
      await useAppStore.getState().updateAppSettings({ launch_at_login: true })
    })
    expect(
      nativeSpy.mock.calls.some(([c]) => c.op === 'update_app_settings' && c.patch.launch_at_login === true),
    ).toBe(true)

    // On backend_unavailable error, re-reads GetAppSettings and NEVER auto-resends!
    nativeSpy.mockClear()
    querySpy.mockClear()
    nativeSpy.mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'backend_unavailable',
        message: 'SMAppService registration failed',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    let ok: unknown
    await act(async () => {
      ok = await useAppStore.getState().updateAppSettings({ launch_at_login: false })
    })
    await flush()
    expect(ok).toBeNull()
    expect(nativeSpy).toHaveBeenCalledTimes(1)
    expect(querySpy.mock.calls.some(([q]) => q.op === 'get_app_settings')).toBe(true)

    // Send shortcut switch & preferred_editor/terminal Set/Clear patches stay on hex_command
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      await useAppStore.getState().updateAppSettings({
        send_shortcut_mode: 'cmd_enter',
        preferred_editor: { op: 'set', value: 'zed' },
        preferred_terminal: { op: 'clear' },
      })
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'update_app_settings')).toBe(true)
    expect(useAppStore.getState().appSettings?.send_shortcut_mode).toBe('cmd_enter')
    expect(useAppStore.getState().appSettings?.preferred_editor).toBe('zed')
    expect(useAppStore.getState().appSettings?.preferred_terminal).toBeNull()
  })

  it('fails closed (ZERO fallback to client.command) whenever client.nativeCommand is unavailable on privileged ops', async () => {
    await mountApp()
    const sid = useAppStore.getState().activeSessionId!
    const origClient = useAppStore.getState().client
    const cmdSpy = vi.fn(origClient.command.bind(origClient))
    const clientWithoutNative = {
      ...origClient,
      query: origClient.query.bind(origClient),
      command: cmdSpy,
      subscribe: origClient.subscribe.bind(origClient),
      dispose: origClient.dispose.bind(origClient),
      setResyncHandler: origClient.setResyncHandler.bind(origClient),
      setHostErrorHandler: origClient.setHostErrorHandler.bind(origClient),
      setHostCommandAckHandler: origClient.setHostCommandAckHandler.bind(origClient),
      setWorkspaceBoundHandler: origClient.setWorkspaceBoundHandler.bind(origClient),
      pickAndBindWorkspace: origClient.pickAndBindWorkspace.bind(origClient),
      nativeCommand: undefined,
    }
    await act(async () => {
      useAppStore.setState({ client: clientWithoutNative })
    })

    let settingsRes: unknown
    let mcpRes: unknown
    let skillRes: unknown
    let approvalRes: unknown
    let permRes: unknown
    await act(async () => {
      settingsRes = await useAppStore.getState().updateAppSettings({ launch_at_login: true })
      mcpRes = await useAppStore.getState().addMcpServer({
        name: 'blocked-mcp',
        transport: { kind: 'stdio', command: 'npx', args: [], env_keys: [] },
      })
      skillRes = await useAppStore.getState().createSkill({
        name: 'blocked-skill',
        trigger_description: 'desc',
        scope: { kind: 'global' },
        body_markdown: '# Body',
      })
      approvalRes = await useAppStore.getState().resolveToolApproval({
        sessionId: sid,
        approvalId: 'appr-block-1',
        resolution: 'approved_session',
        requiresHostReceipt: false,
      })
      permRes = await useAppStore.getState().setSessionPermissionMode(sid, 'workspace_auto')
    })
    await flush()

    expect(settingsRes).toBeNull()
    expect(mcpRes).toBeNull()
    expect(skillRes).toBeNull()
    expect(approvalRes).toBe('failed')
    expect(permRes).toBe(false)
    expect(cmdSpy).not.toHaveBeenCalled()
  })

  it('wires UpdateSessionMeta (pin/archive/rename), is_instant, chunked ReadAvatar + revocation, AddMcpServer, CreateSkill, and DedupeMemories', async () => {
    await mountApp()
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    let createdId = ''
    await act(async () => {
      const created = await useAppStore.getState().createNewSession(undefined, undefined, 'Quick check', { isInstant: true })
      expect(created?.is_instant).toBe(true)
      createdId = created!.session_id
      await useAppStore.getState().updateSessionMeta(createdId, { title: 'Pinned Audit', pinned: true })
    })
    await flush()
    expect(useAppStore.getState().sessions.find((s) => s.session_id === createdId)?.pinned).toBe(true)
    expect(useAppStore.getState().sessions.find((s) => s.session_id === createdId)?.title).toBe('Pinned Audit')

    await act(async () => {
      await useAppStore.getState().updateSessionMeta(createdId, { archived: true })
    })
    expect(useAppStore.getState().sessions.some((s) => s.session_id === createdId)).toBe(false)
    await act(async () => {
      await useAppStore.getState().setIncludeArchivedSessions(true)
    })
    expect(useAppStore.getState().sessions.some((s) => s.session_id === createdId)).toBe(true)

    // PickAvatarImage -> UploadAvatar -> chunked ReadAvatar Blob URL -> explicit revocation
    const createUrlSpy = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:avatar-test-1')
    const revokeUrlSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})
    let blobUrl: string | null = null
    await act(async () => {
      const picked = await useAppStore.getState().pickAvatarImage()
      expect(picked?.attachment_token).toBeTruthy()
      const uploaded = await useAppStore
        .getState()
        .uploadAvatar({ kind: 'bot', bot_id: 'bot-architect' }, picked!.attachment_token)
      expect(uploaded?.hash).toBeTruthy()
      blobUrl = await useAppStore.getState().loadAvatarUrl(uploaded!.hash)
      useAppStore.getState().revokeAllMediaUrls()
    })
    expect(blobUrl).toBe('blob:avatar-test-1')
    expect(revokeUrlSpy).toHaveBeenCalledWith('blob:avatar-test-1')
    createUrlSpy.mockRestore()
    revokeUrlSpy.mockRestore()

    // AddMcpServer & CreateSkill ALWAYS route via nativeCommand; rejects ':' in skill name; DedupeMemories works
    let mcpName: string | undefined
    let skillName: string | undefined
    let badSkill: unknown
    let dedupe: unknown
    await act(async () => {
      const mcp = await useAppStore.getState().addMcpServer({
        name: 'sqlite-local',
        transport: { kind: 'stdio', command: 'npx', args: ['-y', 'mcp-sqlite'], env_keys: ['SQLITE_PATH'] },
      })
      mcpName = mcp?.name
      const skill = await useAppStore.getState().createSkill({
        name: 'release-check',
        trigger_description: 'Verify release checklist',
        scope: { kind: 'global' },
        body_markdown: '# Release Check\nRun gates.',
      })
      skillName = skill?.name
      badSkill = await useAppStore.getState().createSkill({
        name: 'bad:name',
        trigger_description: 'Bad',
        scope: { kind: 'global' },
        body_markdown: 'Body',
      })
      dedupe = await useAppStore.getState().dedupeMemories({ dry_run: false })
    })
    await flush()
    expect(mcpName).toBe('sqlite-local')
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'add_mcp_server')).toBe(true)
    expect(skillName).toBe('release-check')
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'create_skill')).toBe(true)
    expect(badSkill).toBeNull()
    expect(dedupe).not.toBeNull()
  })

  it('§七 + Backend Alignment: TestService(minimal_generation) routes strictly to nativeCommand with ZERO silent downgrade to hex_command/catalog on error or cancel', async () => {
    await mountApp()
    const svcId = useAppStore.getState().services[0].id
    const cmdSpy = vi.spyOn(demo, 'command')
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    await act(async () => {
      await useAppStore.getState().testService(svcId, 'minimal_generation', 'gpt-5')
    })
    expect(
      nativeSpy.mock.calls.some(
        ([c]) => c.op === 'test_service' && c.mode === 'minimal_generation' && c.model_id === 'gpt-5',
      ),
    ).toBe(true)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'test_service')).toBe(false)
    expect(useAppStore.getState().services.find((s) => s.id === svcId)?.test_state.kind).toBe('verified')

    cmdSpy.mockClear()
    nativeSpy.mockReset()
    nativeSpy.mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'user_cancelled',
        message: 'User cancelled native verification',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    let res: unknown
    await act(async () => {
      res = await useAppStore.getState().testService(svcId, 'minimal_generation', 'gpt-5')
    })
    await flush()
    expect(res).toBeNull()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'test_service')).toBe(false)

    nativeSpy.mockClear()
    await act(async () => {
      await useAppStore.getState().testService(svcId, 'catalog')
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'test_service' && c.mode === 'catalog')).toBe(true)
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'test_service')).toBe(false)
  })
})

describe('W32A-UI-WIRE: Composer Queue, Interrupt & Steer, Draft Persistence, Prompt History & Stash', () => {
  it('queues messages while streaming, supports Edit/Delete/Interrupt & Steer, auto-relays on turn_completed, persists drafts in localStorage, and supports ArrowUp/ArrowDown history & Stash/Restore', async () => {
    const el = await mountApp()
    const sid = useAppStore.getState().activeSessionId!
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!

    // 1. Automatic localStorage draft persistence
    await act(async () => {
      setInputValue(textarea, 'Draft persisted safely')
    })
    expect(readPersistedDrafts()[sid]).toBe('Draft persisted safely')

    // 2. 1-click Stash & Restore draft
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-composer-stash-btn]')!.click()
    })
    expect(useAppStore.getState().draftsBySession[sid] ?? '').toBe('')
    expect(useAppStore.getState().stashedDraftBySession[sid]).toBe('Draft persisted safely')
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-composer-stash-btn]')!.click()
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Draft persisted safely')

    // 3. Prompt history via ArrowUp / ArrowDown
    await act(async () => {
      useAppStore.getState().recordSentPrompt(sid, 'First sent prompt')
      useAppStore.getState().recordSentPrompt(sid, 'Second sent prompt')
      useAppStore.getState().setSessionDraft(sid, '')
    })
    await flush()
    const freshTextarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    await act(async () => {
      freshTextarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true, cancelable: true }))
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Second sent prompt')
    await act(async () => {
      freshTextarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true, cancelable: true }))
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('First sent prompt')
    await act(async () => {
      freshTextarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Second sent prompt')

    // 4. Queueing while liveTurn is streaming + Edit + Delete + Auto-Relay on turn_completed
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: 'turn-q-1',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'claude-code',
        model_id: 'claude-sonnet-4-5',
        seq: 10,
        timestamp_ms: Date.now(),
      })
    })
    await act(async () => {
      useAppStore.getState().enqueueComposerMessage(sid, 'Follow-up A')
      useAppStore.getState().enqueueComposerMessage(sid, 'Follow-up B')
    })
    await flush()
    expect(el.querySelectorAll('[data-queued-message]').length).toBe(2)

    const items = useAppStore.getState().queuedMessagesBySession[sid]
    // Delete item B
    await act(async () => {
      el.querySelector<HTMLButtonElement>(`[data-queued-delete="${items[1].id}"]`)!.click()
    })
    expect(useAppStore.getState().queuedMessagesBySession[sid]).toHaveLength(1)

    // Edit item A moves text back to draft and removes from queue
    await act(async () => {
      el.querySelector<HTMLButtonElement>(`[data-queued-edit="${items[0].id}"]`)!.click()
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Follow-up A')
    expect(useAppStore.getState().queuedMessagesBySession[sid]).toHaveLength(0)

    // Enqueue fresh item and complete turn -> auto-relays cleanly via send_message
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      useAppStore.getState().enqueueComposerMessage(sid, 'Auto-relayed turn')
    })
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sid,
        turn_id: 'turn-q-1',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        committed_seq: 11,
        active_generation_ms: 420,
        output_tokens: 50,
        live_tok_per_sec: 50,
        seq: 11,
      })
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message' && c.text === 'Auto-relayed turn')).toBe(true)

    // 5. Interrupt & Steer cancels active turn and immediately sends steered message
    cmdSpy.mockClear()
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: 'turn-q-2',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'claude-code',
        model_id: 'claude-sonnet-4-5',
        seq: 12,
        timestamp_ms: Date.now(),
      })
      useAppStore.getState().enqueueComposerMessage(sid, 'Steer immediately')
    })
    await flush()
    const steerId = useAppStore.getState().queuedMessagesBySession[sid][0].id
    await act(async () => {
      el.querySelector<HTMLButtonElement>(`[data-queued-steer="${steerId}"]`)!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'cancel_turn')).toBe(true)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message' && c.text === 'Steer immediately')).toBe(true)

    // 6. Send failure rollback re-persists draft to localStorage, and switchEmptySessionTarget migrates persisted draft
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'Unsent draft survives failure')
    })
    cmdSpy.mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'backend_unavailable',
        message: 'Transient failure',
        retryable: true,
        recovery_action: { kind: 'none' },
      }),
    )
    await act(async () => {
      await useAppStore.getState().sendMessage(sid)
    })
    await flush()
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Unsent draft survives failure')
    expect(readPersistedDrafts()[sid]).toBe('Unsent draft survives failure')

    let emptySid = ''
    let switchedSid = ''
    await act(async () => {
      const empty = await useAppStore.getState().createNewSession()
      emptySid = empty!.session_id
      useAppStore.getState().setSessionDraft(emptySid, 'Carried across target switch')
      const switched = await useAppStore
        .getState()
        .switchEmptySessionTarget(emptySid, { kind: 'direct_bot', bot_id: 'bot-builder' })
      switchedSid = switched!.session_id
    })
    await flush()
    expect(readPersistedDrafts()[emptySid]).toBeUndefined()
    expect(readPersistedDrafts()[switchedSid]).toBe('Carried across target switch')
  })
})
