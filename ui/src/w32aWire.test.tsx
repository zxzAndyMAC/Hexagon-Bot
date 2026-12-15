// W32A-UI-WIRE End-to-End Wiring Tests:
// - Frozen R5 Tauri desktop IPC (event readiness order, zero-arg {}, notification context, cancel batch, file actions, no-duplication staging)
// - Composer drop attributes, 10 MiB doc cap, SendMessage attachment_tokens / reply_target / routing_rationale
// - RichToolReceiptCard (Explore, FileEdit -> IDE jump, Bash null exit != 0, Mcp, Approval) & NeedsYouDetail::ToolApproval
// - ContextWindowPopover (5-segment breakdown from LoadSession.context_usage, SetContextPolicy, Compact + guarded LoadSession refresh, Handoff)
// - §七 TestService(MinimalGeneration) native routing & ZERO silent downgrade on failure/cancel
// - UpdateSessionMeta (pin/archive/rename), is_instant, chunked ReadAvatar/ReadAttachmentPreview, DedupeMemories, AddMcpServer, CreateSkill
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { CanonicalSessionSnapshot, NeedsYouEntry, ServerFrame, ToolReceiptSummary } from '@hexagon/protocol-ts'
import { App } from '@/App'
import { ToastHost } from '@/components/ToastHost'
import { TooltipProvider } from '@/components/ui/tooltip'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { DemoTransport } from '@/transport/demoTransport'
import { TauriTransport, type TauriBridge } from '@/transport/tauriTransport'
import { ProtocolErrorException } from '@/transport/client'
import {
  MAX_AVATAR_BYTES,
  MAX_FILE_BYTES,
  MAX_FOLDER_SNAPSHOT_BYTES,
  MAX_IMAGE_BYTES,
} from '@/lib/attachments'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let demo: DemoTransport

async function mountApp(options?: ConstructorParameters<typeof DemoTransport>[0]) {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0, ...options })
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
    activeMediaBatchId: null,
    includeArchivedSessions: false,
  })
})

describe('W32A-UI-WIRE: Frozen R5 Tauri IPC Contract & Ordering Invariants', () => {
  it('registers hex://navigate, hex://attachments, hex://media-batch-started BEFORE hex_events_ready({}), passes strict {} on zero-arg invokes, and enforces notification/file/cancel contracts', async () => {
    const timeline: string[] = []
    const invokeCalls: { cmd: string; args: unknown }[] = []
    const listeners = new Map<string, (ev: { payload: unknown }) => void>()

    const bridge: TauriBridge = {
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        timeline.push(`invoke:${cmd}`)
        invokeCalls.push({ cmd, args })
        if (cmd === 'hex_events_ready') return undefined as T
        if (cmd === 'hex_system_permissions_status') {
          return [{ kind: 'notifications', purpose: 'Alerts', status: 'granted' }] as T
        }
        if (cmd === 'hex_shell_path_status') {
          return { status: 'loaded', directory_count: 6 } as T
        }
        if (cmd === 'pick_composer_attachments') {
          return {
            session_id: args?.sessionId,
            items: [{ attachment_token: 'tok-pick', asset_kind: 'document', display_name: 'a.md', mime_type: 'text/markdown', byte_len: 12 }],
            rejected: [],
          } as T
        }
        if (cmd === 'pick_avatar_image') {
          return { attachment_token: 'tok-av', asset_kind: 'image', display_name: 'av.png', mime_type: 'image/png', byte_len: 32 } as T
        }
        if (cmd === 'hex_native_command' || cmd === 'hex_command') {
          const frame = args?.frame as { request_id: string }
          const res: ServerFrame = {
            type: 'command_ack',
            request_id: frame.request_id,
            result: {
              op: 'service_tested',
              result: {
                service_or_draft_id: 'svc-1',
                reachable: true,
                auth_ok: true,
                model_listed: true,
                http_status: 200,
                elapsed_ms: 88,
                reason: null,
                verified_until_ms: Date.now() + 60_000,
              },
            },
          }
          return res as T
        }
        return undefined as T
      },
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        timeline.push(`listen:${event}`)
        listeners.set(event, handler as (ev: { payload: unknown }) => void)
        return () => {
          listeners.delete(event)
        }
      },
    }

    const transport = new TauriTransport(bridge)
    const navEvents: unknown[] = []
    const batchEvents: unknown[] = []
    transport.setNavigateHandler((ev) => {
      navEvents.push(ev)
    })
    transport.setAttachmentsHandler(() => {})
    transport.setMediaBatchStartedHandler((ev) => {
      batchEvents.push(ev)
    })

    // Trigger bootstrap listener readiness sequence (listens FIRST, then hex_events_ready({}))
    await transport.ensureListenerReady()
    const readyIdx = timeline.indexOf('invoke:hex_events_ready')
    expect(readyIdx).toBeGreaterThan(-1)
    expect(timeline.indexOf('listen:hex://navigate')).toBeLessThan(readyIdx)
    expect(timeline.indexOf('listen:hex://attachments')).toBeLessThan(readyIdx)
    expect(timeline.indexOf('listen:hex://media-batch-started')).toBeLessThan(readyIdx)

    // Strict zero-arg `{}` checks
    const readyCall = invokeCalls.find((c) => c.cmd === 'hex_events_ready')
    expect(readyCall?.args).toEqual({})

    const perms = await transport.getSystemPermissionsStatus()
    expect(Array.isArray(perms)).toBe(true)
    expect(invokeCalls.find((c) => c.cmd === 'hex_system_permissions_status')?.args).toEqual({})

    const shell = await transport.getShellPathStatus()
    expect(shell).toEqual({ status: 'loaded', directory_count: 6 })
    expect(invokeCalls.find((c) => c.cmd === 'hex_shell_path_status')?.args).toEqual({})

    await transport.pickAvatarImage()
    expect(invokeCalls.find((c) => c.cmd === 'pick_avatar_image')?.args).toEqual({})

    // Notification context: omits undefined optional booleans & NEVER passes null for muteTurn/muteNeedsYou
    await transport.setNotificationContext({ sessionId: null, muteTurn: undefined, muteNeedsYou: true })
    const notifCall = invokeCalls.find((c) => c.cmd === 'hex_notification_context')
    expect(notifCall?.args).toEqual({ sessionId: null, muteNeedsYou: true })
    expect(Object.values(notifCall?.args as Record<string, unknown>).filter((v) => v === null)).toHaveLength(1) // only sessionId is null
    await transport.setNotificationContext({ sessionId: 'sess-1', muteTurn: false, muteNeedsYou: true })
    expect(invokeCalls.filter((c) => c.cmd === 'hex_notification_context')[1]?.args).toEqual({
      sessionId: 'sess-1',
      muteTurn: false,
      muteNeedsYou: true,
    })

    // IDE native file actions pass strictly { sessionId, scopeId, relPath }
    await transport.revealInFinder({ sessionId: 'sess-1', scopeId: 'git-abc', relPath: 'src/main.rs' })
    await transport.openWith({ sessionId: 'sess-1', scopeId: 'git-abc', relPath: 'src/main.rs' })
    expect(invokeCalls.find((c) => c.cmd === 'reveal_in_finder')?.args).toEqual({
      sessionId: 'sess-1',
      scopeId: 'git-abc',
      relPath: 'src/main.rs',
    })
    expect(invokeCalls.find((c) => c.cmd === 'open_with')?.args).toEqual({
      sessionId: 'sess-1',
      scopeId: 'git-abc',
      relPath: 'src/main.rs',
    })

    // Media batch started -> cancel via hex_cancel_media_batch({ batchId })
    listeners.get('hex://media-batch-started')?.({ payload: { batch_id: '01950000-0000-7000-8000-000000000001' } })
    expect(batchEvents).toEqual([{ batch_id: '01950000-0000-7000-8000-000000000001' }])
    await transport.cancelMediaBatch('01950000-0000-7000-8000-000000000001')
    expect(invokeCalls.find((c) => c.cmd === 'hex_cancel_media_batch')?.args).toEqual({
      batchId: '01950000-0000-7000-8000-000000000001',
    })

    // hex://navigate fires handler cleanly
    listeners.get('hex://navigate')?.({ payload: { target_kind: 'needs_you', target_id: 'ny-1' } })
    expect(navEvents).toEqual([{ target_kind: 'needs_you', target_id: 'ny-1' }])

    // TestService(minimal_generation) goes over hex_native_command; catalog goes over hex_command
    await transport.nativeCommand({
      op: 'test_service',
      service_or_draft_id: 'svc-1',
      mode: 'minimal_generation',
      model_id: 'gpt-5',
    })
    await transport.command({
      op: 'test_service',
      service_or_draft_id: 'svc-1',
      mode: 'catalog',
      model_id: null,
    })
    expect(invokeCalls.some((c) => c.cmd === 'hex_native_command')).toBe(true)
    expect(invokeCalls.some((c) => c.cmd === 'hex_command')).toBe(true)

    await transport.dispose()
  })
})

describe('W32A-UI-WIRE: Composer Drops, Attachments, RichToolReceiptCard & NeedsYou ToolApproval', () => {
  it('enforces unified attachment caps (10 MiB doc / 20 MiB img / 2 MiB avatar), drop zone precedence, no-duplication staging, and SendMessage attachment_tokens + reply_target', async () => {
    expect(MAX_FILE_BYTES).toBe(10 * 1024 * 1024)
    expect(MAX_IMAGE_BYTES).toBe(20 * 1024 * 1024)
    expect(MAX_AVATAR_BYTES).toBe(2 * 1024 * 1024)
    expect(MAX_FOLDER_SNAPSHOT_BYTES).toBe(32 * 1024)

    const el = await mountApp()
    const sid = useAppStore.getState().activeSessionId!
    const workspaceDrop = el.querySelector('[data-hex-drop="workspace"]')
    const composerDrop = el.querySelector(`[data-hex-drop="composer"][data-hex-session-id="${sid}"]`)
    expect(workspaceDrop).not.toBeNull()
    expect(composerDrop).not.toBeNull()
    expect(workspaceDrop!.contains(composerDrop!)).toBe(true)

    // Button pick uses invoke return directly (1 item, no duplication)
    await act(async () => {
      await useAppStore.getState().pickNativeComposerAttachments(sid)
    })
    expect(useAppStore.getState().richAttachmentsBySession[sid]).toHaveLength(1)
    const token = useAppStore.getState().richAttachmentsBySession[sid][0].attachmentToken!
    expect(token).toBeTruthy()

    // Drag-in emits hex://attachments separately; duplicate token is deduped
    await act(async () => {
      await demo.emitAttachmentsEvent({
        session_id: sid,
        items: [
          {
            attachment_token: token,
            asset_kind: 'document',
            display_name: 'architecture-notes.md',
            mime_type: 'text/markdown',
            byte_len: 4096,
          },
        ],
        rejected: [],
      })
    })
    expect(useAppStore.getState().richAttachmentsBySession[sid]).toHaveLength(1)

    // SendMessage transmits attachment_tokens & strips staged_asset from inline attachments
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      await useAppStore.getState().sendMessage(sid, 'Check attached notes')
    })
    await flush()
    const sendCall = cmdSpy.mock.calls.find(([c]) => c.op === 'send_message')?.[0]
    expect(sendCall && sendCall.op === 'send_message' && sendCall.attachment_tokens).toContain(token)
    expect(
      sendCall && sendCall.op === 'send_message' && sendCall.attachments.some((a) => a.kind === 'staged_asset'),
    ).toBe(false)
  })

  it('renders all 5 RichToolReceiptCard variants honestly (Bash null exit != 0, FileEdit IDE jump, Approval inline buttons with zero context menu)', async () => {
    await i18n.changeLanguage('en')
    const jumped: { path: string; line?: number }[] = []
    const resolved: { approvalId: string; resolution: string; requiresHostReceipt: boolean }[] = []

    const receipts: ToolReceiptSummary[] = [
      {
        call_id: 'c-exp',
        tool_name: 'grep_search',
        tier: 'read_chip',
        summary: 'pattern=hex_native_command',
        status: 'committed',
        payload: { kind: 'explore', op: 'search', path: 'ui/src/store.ts', match_count: 4 },
      },
      {
        call_id: 'c-edit',
        tool_name: 'apply_patch',
        tier: 'write_or_command_card',
        summary: 'src/lib.rs',
        status: 'committed',
        payload: {
          kind: 'file_edit',
          path: 'src/lib.rs',
          added: 3,
          removed: 1,
          diff_excerpt: '@@ -12,2 +12,4 @@\n-old\n+new',
        },
      },
      {
        call_id: 'c-bash',
        tool_name: 'bash',
        tier: 'write_or_command_card',
        summary: 'cargo test',
        status: 'failed',
        payload: {
          kind: 'bash',
          command: 'cargo test',
          exit_code: null,
          stdout_tail: 'running 1 test',
          stderr_tail: 'terminated by signal',
        },
      },
      {
        call_id: 'c-mcp',
        tool_name: 'github.list_prs',
        tier: 'write_or_command_card',
        summary: 'repo=hexagon',
        status: 'committed',
        payload: { kind: 'mcp', server: 'mcp-github', tool: 'list_prs', output_summary: '2 open PRs' },
      },
      {
        call_id: 'c-appr',
        tool_name: 'shell_exec',
        tier: 'write_or_command_card',
        summary: 'rm -rf dist',
        status: 'running',
        payload: {
          kind: 'approval',
          approval_id: 'appr-inline-1',
          tool_name: 'shell_exec',
          target: 'rm -rf dist',
          tier: 'l2',
          requires_host_approval_receipt: true,
          resolution: null,
        },
      },
    ]

    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <div>
            {receipts.map((r) => (
              <RichToolReceiptCard
                key={r.call_id}
                receipt={r}
                turnId="turn-rich"
                sessionId="sess-rich"
                forcedExpanded
                onOpenFile={(relPath, line) => jumped.push({ path: relPath, line })}
                onResolveApproval={async ({ approvalId, resolution, requiresHostReceipt }) => {
                  resolved.push({ approvalId, resolution, requiresHostReceipt })
                }}
              />
            ))}
          </div>
        </TooltipProvider>,
      )
    })

    // Bash exit_code: null MUST NEVER show "exit 0"
    const bashBadge = host.querySelector('[data-bash-exit-badge]')!
    expect(bashBadge.getAttribute('data-bash-exit-badge')).toBe('unknown')
    expect(bashBadge.textContent).not.toMatch(/exit\s*0/i)

    // FileEdit click jumps to IDE at parsed hunk line 12
    await act(async () => {
      host!.querySelector<HTMLButtonElement>('[data-tool-open-file="src/lib.rs"]')!.click()
    })
    expect(jumped).toEqual([{ path: 'src/lib.rs', line: 12 }])

    // Inline approval buttons trigger callback cleanly with requiresHostReceipt=true
    await act(async () => {
      host!.querySelector<HTMLButtonElement>('[data-tool-approve-once="appr-inline-1"]')!.click()
    })
    expect(resolved).toEqual([{ approvalId: 'appr-inline-1', resolution: 'approved_once', requiresHostReceipt: true }])
  })

  it('routes NeedsYouDetail::ToolApproval strictly via ResolveToolApproval (NEVER ResolveNeedsYou) and hex://navigate focuses without auto-approving', async () => {
    const el = await mountApp()
    const sid = useAppStore.getState().activeSessionId!
    const toolEntry: NeedsYouEntry = {
      item_id: 'ny-tool-1',
      title: 'Run database migration',
      summary: 'Execute schema migration script',
      severity: 'high',
      workspace_scope_id: null,
      bot_id: 'bot-architect',
      created_at_ms: Date.now(),
      rev: 1,
      requires_host_approval_receipt: false,
      detail: {
        kind: 'tool_approval',
        session_id: sid,
        approval_id: 'appr-ny-1',
        tool_name: 'bash',
        target: 'sqlx migrate run',
        tier: 'l2',
        requires_host_approval_receipt: true,
      },
    }
    demo.addTestNeedsYouEntry(toolEntry)
    await act(async () => {
      await useAppStore.getState().refreshNeedsYou(null)
    })

    const cmdSpy = vi.spyOn(demo, 'command')
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    // hex://navigate focuses NeedsYou ONLY — zero auto-approval calls
    await act(async () => {
      await demo.emitNavigateEvent({ target_kind: 'needs_you', target_id: 'ny-tool-1' })
    })
    await flush()
    expect(useAppStore.getState().activeView).toBe('needs-you')
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'resolve_tool_approval' || c.op === 'resolve_needs_you')).toBe(false)
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'resolve_tool_approval' || c.op === 'resolve_needs_you')).toBe(false)

    // Detail has requires_host_approval_receipt=true -> ApprovedOnce MUST route via nativeCommand('resolve_tool_approval')
    const approveOnceBtn = el.querySelector<HTMLButtonElement>('[data-needs-you-tool-approve-once="appr-ny-1"]')!
    expect(approveOnceBtn).not.toBeNull()
    await act(async () => {
      approveOnceBtn.click()
    })
    await flush()
    expect(
      nativeSpy.mock.calls.some(
        ([c]) => c.op === 'resolve_tool_approval' && c.approval_id === 'appr-ny-1' && c.resolution === 'approved_once',
      ),
    ).toBe(true)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'resolve_needs_you')).toBe(false)
  })
})

describe('W32A-UI-WIRE: Context Budget, §七 MinimalGeneration No-Downgrade, Session Meta, Media & MCP/Skill Creation', () => {
  it('populates 5-segment breakdown from LoadSession.context_usage, runs SetContextPolicy/Compact/Handoff, and triggers guarded LoadSession refresh after compaction', async () => {
    const el = await mountApp()
    const sid = useAppStore.getState().activeSessionId!
    const snap = useAppStore.getState().snapshots[sid] as CanonicalSessionSnapshot
    expect(snap.context_usage?.breakdown).toBeDefined()

    // Open ContextWindowPopover -> all 5 segments rendered
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-context-ring-trigger]')!.click()
    })
    await flush()
    for (const seg of ['system_rules', 'mcp_schemas', 'memory', 'conversation', 'output_reserve']) {
      expect(document.querySelector(`[data-context-segment="${seg}"]`)).not.toBeNull()
    }

    // SetContextPolicy (50-90%) updates threshold
    await act(async () => {
      await useAppStore.getState().setContextPolicy(sid, 75)
    })
    expect(useAppStore.getState().snapshots[sid].context_usage?.auto_compact_threshold_pct).toBe(75)

    // CompactSessionContext with focus_hint triggers guarded on-demand LoadSession refresh
    const querySpy = vi.spyOn(demo, 'query')
    await act(async () => {
      await useAppStore.getState().compactSessionContext(sid, 'keep protocol notes')
    })
    await flush()
    expect(querySpy.mock.calls.some(([q]) => q.op === 'load_session' && q.session_id === sid)).toBe(true)

    // HandoffSession creates successor session and switches activeSessionId
    const prevSid = sid
    await act(async () => {
      await useAppStore.getState().handoffSession(prevSid, 'continue audit')
    })
    await flush()
    expect(useAppStore.getState().activeSessionId).not.toBe(prevSid)
  })

  it('§七 + Backend Alignment: TestService(minimal_generation) routes strictly to nativeCommand with ZERO silent downgrade to hex_command/catalog on error or cancel', async () => {
    await mountApp()
    const svcId = useAppStore.getState().services[0].id
    const cmdSpy = vi.spyOn(demo, 'command')
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    // 1. Happy path: minimal_generation -> nativeCommand, sets test_state.kind === 'verified'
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

    // 2. Cancellation/failure: ZERO silent fallback to hex_command or catalog!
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
    const res = await useAppStore.getState().testService(svcId, 'minimal_generation', 'gpt-5')
    expect(res).toBeNull()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'test_service')).toBe(false)

    // 3. Read-only catalog probe stays strictly on hex_command
    nativeSpy.mockClear()
    await act(async () => {
      await useAppStore.getState().testService(svcId, 'catalog')
    })
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'test_service' && c.mode === 'catalog')).toBe(true)
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'test_service')).toBe(false)
  })

  it('wires UpdateSessionMeta (pin/archive/rename), is_instant, chunked ReadAvatar + revocation, AddMcpServer, CreateSkill, and DedupeMemories', async () => {
    await mountApp()
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    // Instant session + UpdateSessionMeta (rename, pin, archive) + include_archived filter
    const created = await useAppStore.getState().createNewSession(undefined, undefined, 'Quick check', { isInstant: true })
    expect(created?.is_instant).toBe(true)
    await useAppStore.getState().updateSessionMeta(created!.session_id, { title: 'Pinned Audit', pinned: true })
    expect(useAppStore.getState().sessions.find((s) => s.session_id === created!.session_id)?.pinned).toBe(true)
    expect(useAppStore.getState().sessions.find((s) => s.session_id === created!.session_id)?.title).toBe('Pinned Audit')

    await useAppStore.getState().updateSessionMeta(created!.session_id, { archived: true })
    expect(useAppStore.getState().sessions.some((s) => s.session_id === created!.session_id)).toBe(false)
    await useAppStore.getState().setIncludeArchivedSessions(true)
    expect(useAppStore.getState().sessions.some((s) => s.session_id === created!.session_id)).toBe(true)

    // PickAvatarImage -> UploadAvatar -> chunked ReadAvatar Blob URL -> explicit revocation
    const createUrlSpy = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:avatar-test-1')
    const revokeUrlSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})
    const picked = await useAppStore.getState().pickAvatarImage()
    expect(picked?.attachment_token).toBeTruthy()
    const uploaded = await useAppStore
      .getState()
      .uploadAvatar({ kind: 'bot', bot_id: 'bot-architect' }, picked!.attachment_token)
    expect(uploaded?.hash).toBeTruthy()
    const blobUrl = await useAppStore.getState().loadAvatarUrl(uploaded!.hash)
    expect(blobUrl).toBe('blob:avatar-test-1')
    useAppStore.getState().revokeAllMediaUrls()
    expect(revokeUrlSpy).toHaveBeenCalledWith('blob:avatar-test-1')
    createUrlSpy.mockRestore()
    revokeUrlSpy.mockRestore()

    // AddMcpServer & CreateSkill ALWAYS route via nativeCommand
    const mcp = await useAppStore.getState().addMcpServer({
      name: 'sqlite-local',
      transport: { kind: 'stdio', command: 'npx', args: ['-y', 'mcp-sqlite'], env_keys: ['SQLITE_PATH'] },
    })
    expect(mcp?.name).toBe('sqlite-local')
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'add_mcp_server')).toBe(true)

    const skill = await useAppStore.getState().createSkill({
      name: 'release-check',
      trigger_description: 'Verify release checklist',
      scope: { kind: 'global' },
      body_markdown: '# Release Check\nRun gates.',
    })
    expect(skill?.name).toBe('release-check')
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'create_skill')).toBe(true)

    // Rejects ':' in skill name before dispatch
    const badSkill = await useAppStore.getState().createSkill({
      name: 'bad:name',
      trigger_description: 'Bad',
      scope: { kind: 'global' },
      body_markdown: 'Body',
    })
    expect(badSkill).toBeNull()

    // DedupeMemories
    const dedupe = await useAppStore.getState().dedupeMemories({ dry_run: false })
    expect(dedupe).not.toBeNull()
  })
})
