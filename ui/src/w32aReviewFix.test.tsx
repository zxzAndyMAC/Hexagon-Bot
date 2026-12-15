// Focused B1–B4 Regression Tests for W32A-UI-WIRE Review Fix (<= 550 lines, zero act() warnings).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { NeedsYouEntry, QueryRequest, QueryResponse } from '@hexagon/protocol-ts'
import { App } from '@/App'
import { ToastHost } from '@/components/ToastHost'
import { TooltipProvider } from '@/components/ui/tooltip'
import { AvatarSetupDialog } from '@/components/ui/AvatarSetupDialog'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException, type HexClient } from '@/transport/client'
import { shouldRouteAppSettingsNative } from '@/transport/nativeCommandRouting'
import { sanitizeCustomAvatarMap, sanitizeCustomAvatarMeta } from '@/lib/customAvatars'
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
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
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
  await act(async () => {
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
      customAvatars: {},
    })
  })
})

describe('B1 — Queue Auto-Relay Draft/Attachment Isolation, pastedSnippets & Steer Concurrency Guard', () => {
  it('isolates relayNextQueuedMessage from active composer draft/attachments/replyTo, re-queues on failure, clears pastedSnippets on streaming enqueue, and prevents steer/turn_completed race', async () => {
    const el = await mountApp()
    const sid = useAppStore.getState().activeSessionId!
    const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})

    // Seed active composer state: draft, localStorage draft, rich attachment with previewUrl, inline attachment, replyTo
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'Active unsent draft')
      useAppStore.getState().addAttachment(sid, { kind: 'file_ref', display_path: 'README.md', mime_type: 'text/markdown', byte_len: 10 })
      useAppStore.getState().addRichAttachments(sid, [
        {
          id: 'rich-1',
          kind: 'image',
          label: 'shot.png',
          fileName: 'shot.png',
          detail: '256 B',
          content: '',
          mimeType: 'image/png',
          sizeBytes: 256,
          previewDataUrl: 'blob:composer-preview-keep',
        },
      ])
      useAppStore.getState().setReplyTo(sid, {
        target_session_id: sid,
        target_seq: 1,
        author_display: 'Architect',
        excerpt: 'prior line',
      })
      // Enqueue without clobbering active draft: set queued directly so active draft remains
      useAppStore.setState((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sid]: [{ id: 'q-iso-1', sessionId: sid, text: 'Queued background msg', mentions: [], createdAtMs: Date.now() }],
        },
      }))
    })

    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      const ok = await useAppStore.getState().relayNextQueuedMessage(sid)
      expect(ok).toBe(true)
    })
    await flush()

    // Queued send MUST NOT attach composer files/replyTo, MUST NOT clear draft/localStorage, MUST NOT revoke composer previewUrl!
    const relayedCall = cmdSpy.mock.calls.find(([c]) => c.op === 'send_message' && c.text === 'Queued background msg')?.[0]
    expect(relayedCall && relayedCall.op === 'send_message' && relayedCall.attachments).toHaveLength(0)
    expect(relayedCall && relayedCall.op === 'send_message' && relayedCall.reply_to).toBeUndefined()
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Active unsent draft')
    expect(readPersistedDrafts()[sid]).toBe('Active unsent draft')
    expect(useAppStore.getState().attachmentsBySession[sid]).toHaveLength(1)
    expect(useAppStore.getState().richAttachmentsBySession[sid]).toHaveLength(1)
    expect(useAppStore.getState().replyToBySession[sid]).not.toBeNull()
    expect(revokeSpy).not.toHaveBeenCalledWith('blob:composer-preview-keep')

    // Failed relay pushes item back to front of queue WITHOUT touching composer draft!
    await act(async () => {
      useAppStore.setState((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sid]: [
            { id: 'q-fail-1', sessionId: sid, text: 'Fails first', mentions: [], createdAtMs: Date.now() },
            { id: 'q-next-2', sessionId: sid, text: 'Stays second', mentions: [], createdAtMs: Date.now() + 1 },
          ],
        },
      }))
    })
    cmdSpy.mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'backend_unavailable',
        message: 'Network blip',
        retryable: true,
        recovery_action: { kind: 'none' },
      }),
    )
    await act(async () => {
      const ok = await useAppStore.getState().relayNextQueuedMessage(sid)
      expect(ok).toBe(false)
    })
    await flush()
    expect(useAppStore.getState().queuedMessagesBySession[sid].map((x) => x.id)).toEqual(['q-fail-1', 'q-next-2'])
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Active unsent draft')
    expect(readPersistedDrafts()[sid]).toBe('Active unsent draft')

    // Streaming submit with EMPTY draft + non-empty pastedSnippets MUST queue and clear pastedSnippetsBySession
    cmdSpy.mockClear()
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, '')
      useAppStore.setState((s) => ({
        attachmentsBySession: { ...s.attachmentsBySession, [sid]: [] },
        richAttachmentsBySession: { ...s.richAttachmentsBySession, [sid]: [] },
        queuedMessagesBySession: { ...s.queuedMessagesBySession, [sid]: [] },
      }))
      useAppStore.getState().addPastedSnippet(sid, {
        id: 'snip-1',
        text: 'const x = 42;\n'.repeat(12),
        lineCount: 12,
        charCount: 168,
        isCode: true,
        createdAt: Date.now(),
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: 'turn-b1-stream',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'claude-code',
        model_id: 'claude-sonnet-4-5',
        seq: 20,
        timestamp_ms: Date.now(),
      })
    })
    await flush()
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message')).toBe(false)
    expect(useAppStore.getState().queuedMessagesBySession[sid]).toHaveLength(1)
    expect(useAppStore.getState().pastedSnippetsBySession[sid] ?? []).toHaveLength(0)

    // Concurrency guard: interruptAndRequeueQueued + simultaneous turn_completed MUST NOT double-send
    const steerItem = useAppStore.getState().queuedMessagesBySession[sid][0]
    await act(async () => {
      useAppStore.setState((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sid]: [
            steerItem,
            { id: 'q-after', sessionId: sid, text: 'Wait for steer', mentions: [], createdAtMs: Date.now() + 2 },
          ],
        },
      }))
    })
    cmdSpy.mockClear()
    let concurrentRelayBlocked = false
    cmdSpy.mockImplementation(async (req) => {
      if (req.op === 'cancel_turn') {
        useAppStore.getState().applyStreamDelta({
          kind: 'turn_completed',
          session_id: sid,
          turn_id: 'turn-b1-stream',
          bot_id: 'bot-architect',
          attempt_epoch: 1,
          committed_seq: 21,
          active_generation_ms: 100,
          output_tokens: 10,
          live_tok_per_sec: 10,
          seq: 21,
        })
        // Simulate concurrent auto-relay trying to fire while interruptAndRequeueQueued is still in flight
        concurrentRelayBlocked =
          useAppStore.getState().isQueueDispatchInFlight(sid) &&
          !(await useAppStore.getState().relayNextQueuedMessage(sid))
      }
      return DemoTransport.prototype.command.call(demo, req)
    })
    // Verify immediately upon interruptAndRequeueQueued completion that the turn_completed fired during cancel_turn
    // was blocked by the per-session in-flight guard and steerItem was sent FIRST and strictly ONCE.
    await act(async () => {
      await useAppStore.getState().interruptAndRequeueQueued(sid, steerItem.id)
    })
    await flush()
    expect(concurrentRelayBlocked).toBe(true)
    const sentMsgs = cmdSpy.mock.calls.filter(([c]) => c.op === 'send_message').map(([c]) => c.op === 'send_message' && c.text)
    expect(sentMsgs[0]).toBe(steerItem.text)
    expect(sentMsgs.filter((t) => t === steerItem.text)).toHaveLength(1)
    revokeSpy.mockRestore()
  })
})

describe('B2 — Zero blob: URLs in localStorage, Daemon Avatar Resolution, Dialog Staged Reset & Media Hardening', () => {
  it('strips blob: URLs on write and read, resolves daemon avatar.hash across display surfaces, and stages Reset until Save in AvatarSetupDialog', async () => {
    // 1. Pure sanitizer & store setCustomAvatar NEVER persist blob: URLs
    expect(sanitizeCustomAvatarMeta({ dataUrl: 'blob:http://localhost/dead-1', shape: 'circle', zoom: 1.2 })).toEqual({
      shape: 'circle',
      zoom: 1.2,
    })
    expect(sanitizeCustomAvatarMap({ 'bot:b1': { dataUrl: 'blob:http://localhost/dead-2' } })).toEqual({})

    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setCustomAvatar('bot:bot-architect', {
        dataUrl: 'blob:http://localhost/ephemeral',
        shape: 'circle',
        zoom: 1.3,
      })
    })
    const storedRaw = localStorage.getItem('hexagon.w3.customAvatars') ?? ''
    expect(storedRaw).not.toContain('blob:')
    expect(JSON.parse(storedRaw)['bot:bot-architect']).toEqual({ shape: 'circle', zoom: 1.3 })

    // 2. Display surface resolves daemon bot.avatar.hash via avatarBlobUrlsByHash + lazy loadAvatarUrl
    const createUrlSpy = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:daemon-avatar-live')
    const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})
    let uploadedHash = ''
    await act(async () => {
      const picked = await useAppStore.getState().pickAvatarImage()
      const spec = await useAppStore
        .getState()
        .uploadAvatar({ kind: 'bot', bot_id: 'bot-architect' }, picked!.attachment_token)
      uploadedHash = spec!.hash
    })
    await flush()
    const imgInSidebar = el.querySelector<HTMLImageElement>('img[src="blob:daemon-avatar-live"]')
    expect(imgInSidebar).not.toBeNull()

    // 3. AvatarSetupDialog Reset -> Cancel keeps daemon avatar; Reset -> Save calls deleteAvatar
    const dialogHost = document.createElement('div')
    document.body.appendChild(dialogHost)
    const dialogRoot = createRoot(dialogHost)
    const cmdSpy = vi.spyOn(demo, 'command')
    const onSave = vi.fn()
    await act(async () => {
      dialogRoot.render(
        <TooltipProvider delayDuration={0}>
          <AvatarSetupDialog
            open
            onOpenChange={() => {}}
            mode="bot"
            entityId="bot-architect"
            entityName="Architect"
            avatarHash={uploadedHash}
            onSave={onSave}
          />
        </TooltipProvider>,
      )
    })
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-avatar-reset-btn]')!.click()
    })
    // Reset alone MUST NOT invoke delete_avatar!
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'delete_avatar')).toBe(false)
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-avatar-cancel-btn]')!.click()
    })
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'delete_avatar')).toBe(false)

    // Clicking Save after staged Reset invokes delete_avatar & calls onSave(null)
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-avatar-save-btn]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'delete_avatar')).toBe(true)
    expect(onSave).toHaveBeenCalledWith(null)

    await act(async () => dialogRoot.unmount())
    dialogHost.remove()
    createUrlSpy.mockRestore()
    revokeSpy.mockRestore()
  })

  it('hardens mediaAssetsSlice: aborts stale client, rejects incomplete/non-advancing chunks fail-closed, and preserves shared prevHash across entities', async () => {
    await mountApp()
    const createUrlSpy = vi.spyOn(URL, 'createObjectURL').mockImplementation(() => `blob:hardened-${Math.random()}`)
    const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})

    // 1. Incomplete / non-advancing chunk (done: false, next_offset: 0) MUST fail closed with null & zero Blob creation
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'read_avatar' && req.avatar_hash === 'f'.repeat(64)) {
        return {
          op: 'avatar_chunk',
          avatar_hash: req.avatar_hash,
          mime_type: 'image/png',
          total_bytes: 100,
          offset: 0,
          data_base64: 'AAAA',
          next_offset: 0,
          done: false,
        }
      }
      return origQuery(req)
    })
    const badUrl = await useAppStore.getState().loadAvatarUrl('f'.repeat(64))
    expect(badUrl).toBeNull()
    expect(createUrlSpy).not.toHaveBeenCalled()

    // 2. Client swap mid-flight MUST abort before caching/creating Blob URL
    let resolveSlow!: (v: QueryResponse) => void
    querySpy.mockImplementationOnce(
      () =>
        new Promise<QueryResponse>((resolve) => {
          resolveSlow = resolve
        }),
    )
    const inflight = useAppStore.getState().loadAvatarUrl('e'.repeat(64))
    const nextDemo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(nextDemo)
      await useAppStore.getState().bootstrap()
    })
    resolveSlow({
      op: 'avatar_chunk',
      avatar_hash: 'e'.repeat(64),
      mime_type: 'image/png',
      total_bytes: 4,
      offset: 0,
      data_base64: 'AAAA',
      next_offset: null,
      done: true,
    })
    expect(await inflight).toBeNull()
    expect(useAppStore.getState().avatarBlobUrlsByHash['e'.repeat(64)]).toBeUndefined()

    // 3. Cross-entity shared prevHash is NOT revoked when another Bot still references it
    let sharedHash = ''
    await act(async () => {
      const p1 = await useAppStore.getState().pickAvatarImage()
      const s1 = await useAppStore.getState().uploadAvatar({ kind: 'bot', bot_id: 'bot-architect' }, p1!.attachment_token)
      sharedHash = s1!.hash
      await useAppStore.getState().loadAvatarUrl(sharedHash)
      // Share identical content-addressed hash onto bot-coder as well
      useAppStore.setState((s) => ({
        bots: s.bots.map((b) => (b.bot_id === 'bot-coder' ? { ...b, avatar: s1 } : b)),
      }))
    })
    await flush()
    expect(useAppStore.getState().avatarBlobUrlsByHash[sharedHash]).toBeTruthy()
    revokeSpy.mockClear()
    await act(async () => {
      await useAppStore.getState().deleteAvatar({ kind: 'bot', bot_id: 'bot-architect' })
    })
    expect(useAppStore.getState().avatarBlobUrlsByHash[sharedHash]).toBeTruthy()
    expect(revokeSpy).not.toHaveBeenCalled()

    createUrlSpy.mockRestore()
    revokeSpy.mockRestore()
  })
})

describe('B3 & B4 — Tauri DOM Drop Short-Circuit & Privileged Fail-Closed Matrix', () => {
  it('B3: short-circuits ChatView DOM drop in Tauri mode with zero legacy file_ref attachments', async () => {
    const el = await mountApp()
    const sid = useAppStore.getState().activeSessionId!
    // Mark current client as tauri mode to exercise desktop drop guard
    await act(async () => {
      useAppStore.setState((s) => ({ client: Object.assign(Object.create(Object.getPrototypeOf(s.client)), s.client, { mode: 'tauri' }) }))
    })
    const dropTarget = el.querySelector<HTMLElement>('[data-hex-drop="workspace"]')!
    const fakeFile = new File(['hello'], 'dropped.txt', { type: 'text/plain' })
    const dt = { files: [fakeFile], items: [], getData: () => 'file:///tmp/repo' }
    await act(async () => {
      const ev = new Event('drop', { bubbles: true, cancelable: true }) as unknown as DragEvent
      Object.defineProperty(ev, 'dataTransfer', { value: dt })
      dropTarget.dispatchEvent(ev)
    })
    await flush()
    expect(useAppStore.getState().richAttachmentsBySession[sid] ?? []).toHaveLength(0)
    expect(useAppStore.getState().attachmentsBySession[sid] ?? []).toHaveLength(0)
  })

  it('B4: fail-closed when appSettingsLoaded=false, missing client.nativeCommand across ALL privileged ops, and resolveNeedsYou rejects tool_approval', async () => {
    // 1. Pure routing fail-closed when current settings are null
    expect(shouldRouteAppSettingsNative(null, { default_autonomy_tier: 'l2' })).toBe(true)
    expect(
      shouldRouteAppSettingsNative(null, {
        spend_guardrails: { daily_hard_cap_micro_usd: 1_000_000, max_tool_steps_per_turn: 10, group_loop_breaker_enabled: true },
      }),
    ).toBe(true)

    await mountApp()
    const sid = useAppStore.getState().activeSessionId!
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    // With appSettingsLoaded === false, spend_guardrails MUST route to nativeCommand even when tightening!
    await act(async () => {
      useAppStore.setState({ appSettingsLoaded: false })
      await useAppStore.getState().updateAppSettings({
        spend_guardrails: { daily_hard_cap_micro_usd: 1_000_000, max_tool_steps_per_turn: 10, group_loop_breaker_enabled: true },
      })
    })
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'update_app_settings')).toBe(true)

    // 2. Missing client.nativeCommand fails closed (ProtocolErrorException unauthorized) with ZERO client.command calls!
    const origClient = useAppStore.getState().client
    const cmdSpy = vi.fn(origClient.command.bind(origClient))
    const noNativeClient: HexClient = {
      ...origClient,
      mode: origClient.mode,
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
    const nativeNeedsYou: NeedsYouEntry = {
      item_id: 'ny-native-1',
      title: 'Confirm host action',
      summary: 'Requires receipt',
      severity: 'high',
      workspace_scope_id: null,
      bot_id: 'bot-architect',
      created_at_ms: Date.now(),
      rev: 1,
      requires_host_approval_receipt: true,
      detail: {
        kind: 'bot_question',
        session_id: sid,
        bot_id: 'bot-architect',
        question: 'Proceed?',
        options: [],
        allow_multiple: false,
      },
    }
    const toolApprovalEntry: NeedsYouEntry = {
      ...nativeNeedsYou,
      item_id: 'ny-tool-forbid',
      detail: {
        kind: 'tool_approval',
        session_id: sid,
        approval_id: 'appr-forbid',
        tool_name: 'bash',
        target: 'ls',
        tier: 'l2',
        requires_host_approval_receipt: false,
      },
    }

    await act(async () => {
      useAppStore.setState({ client: noNativeClient })
      expect(await useAppStore.getState().testService('svc-openai-direct', 'minimal_generation', 'gpt-5')).toBeNull()
      expect(await useAppStore.getState().beginCredentialEnrollment('draft-1')).toBeNull()
      expect(await useAppStore.getState().resolveNeedsYou(nativeNeedsYou, { kind: 'approve' })).toBe('failed')
      expect(await useAppStore.getState().resolveNeedsYou(toolApprovalEntry, { kind: 'approve' })).toBe('failed')
      expect(
        await useAppStore.getState().resolveToolApproval({
          sessionId: sid,
          approvalId: 'appr-1',
          resolution: 'approved_session',
          requiresHostReceipt: false,
        }),
      ).toBe('failed')
      expect(await useAppStore.getState().addMcpServer({ name: 'm', transport: { kind: 'stdio', command: 'x', args: [], env_keys: [] } })).toBeNull()
      expect(await useAppStore.getState().createSkill({ name: 's', trigger_description: 'd', scope: { kind: 'global' }, body_markdown: 'b' })).toBeNull()
      expect(await useAppStore.getState().setSessionPermissionMode(sid, 'workspace_auto')).toBe(false)
      expect(await useAppStore.getState().updateAppSettings({ launch_at_login: true })).toBeNull()
    })
    // Non-delegate connector (e.g. linear: uses_local_delegate=false) prepares via command then MUST NOT call complete_connector_auth via command!
    cmdSpy.mockClear()
    await act(async () => {
      expect(await useAppStore.getState().connectConnector('linear', ['read'])).toBeNull()
    })
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'complete_connector_auth')).toBe(false)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'resolve_needs_you')).toBe(false)
  })
})
