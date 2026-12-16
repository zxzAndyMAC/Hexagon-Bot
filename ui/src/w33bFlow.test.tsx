// W33B-UI Full-Flow Vitest Regression Suite (<= 600L, 0 React act() warnings):
// 1-4: Live SQLite draft RPC (0 localStorage) & race guard; Demo fallback; 400ms debounce, switch flush, 48 KiB guard & switch-back preservation; missing attachment alert, resend_token & new-token rehydration
// 5-8: Guardian approval meta; MCP lazy badge; setClient/deleteSession cleanup; single-flight SaveSessionDraft, sendMessage inFlightSave barrier & Live stashed_text preservation
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { CommandRequest, GuardianReviewSource, QueryRequest, SessionDraft, ToolReceiptSummary } from '@hexagon/protocol-ts'
import { ChatComposer } from '@/components/chat/ChatComposer'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { ConnectorsMcpSkillsTab } from '@/components/settings/ConnectorsMcpSkillsTab'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport } from '@/transport/demoTransport'
import type { HexClient } from '@/transport/client'
import { demoSha256Hex } from '@/transport/demoW3Seed'
import { DRAFT_DEBOUNCE_MS, PERSISTED_DRAFTS_KEY, STASHED_DRAFTS_KEY } from '@/stores/draftPersistence'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null

function createLiveClientProxy(backing: DemoTransport): HexClient {
  return {
    mode: 'tauri',
    query: (req) => backing.query(req),
    command: (req) => backing.command(req),
    nativeCommand: (req) => backing.command(req),
    pickComposerAttachments: (sid) => backing.pickComposerAttachments(sid),
    pasteComposerImage: (sid) => backing.pasteComposerImage(sid),
    pickAvatarImage: () => backing.pickAvatarImage(),
    cancelMediaBatch: (id) => backing.cancelMediaBatch(id),
    revealInFinder: (a) => backing.revealInFinder(a),
    openWith: (a) => backing.openWith(a),
    setNotificationContext: (c) => backing.setNotificationContext(c),
    getSystemPermissionsStatus: () => backing.getSystemPermissionsStatus(),
    requestSystemPermission: (k) => backing.requestSystemPermission(k),
    openSystemPermissionSettings: (k) => backing.openSystemPermissionSettings(k),
    getShellPathStatus: () => backing.getShellPathStatus(),
    pickAndBindWorkspace: () => backing.pickAndBindWorkspace(),
    subscribe: (topic, handlers, options) => backing.subscribe(topic, handlers, options),
    unsubscribe: (subId) => backing.unsubscribe(subId),
    setResyncHandler: (h) => backing.setResyncHandler(h),
    setHostErrorHandler: (h) => backing.setHostErrorHandler(h),
    setHostCommandAckHandler: (h) => backing.setHostCommandAckHandler(h),
    setWorkspaceBoundHandler: (h) => backing.setWorkspaceBoundHandler(h),
    setNavigateHandler: (h) => backing.setNavigateHandler(h),
    setAttachmentsHandler: (h) => backing.setAttachmentsHandler(h),
    setMediaBatchStartedHandler: (h) => backing.setMediaBatchStartedHandler(h),
    getDaemonInstanceEpoch: () => backing.getDaemonInstanceEpoch(),
    dispose: () => backing.dispose(),
  }
}

async function renderNode(node: React.ReactNode): Promise<HTMLElement> {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => { root!.render(node) })
  return host
}

async function flushMicrotasks(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i += 1) {
    await act(async () => { await Promise.resolve() })
  }
}

function ComposerHarness({ sessionId, onOpenFilePicker = () => {} }: { sessionId: string; onOpenFilePicker?: (folder: boolean) => void }) {
  const sendMessage = useAppStore((s) => s.sendMessage)
  const backends = useAppStore((s) => s.backends)
  return (
    <TooltipProvider delayDuration={0}>
      <ChatComposer
        sessionId={sessionId} mac={false} isTauriMode={true} liveTurnActive={false}
        workspace={{ kind: 'unbound' }} observedWorkspacePaths={[]} activeGroup={null} activeGroupMembers={[]}
        activeBackend={backends[0] ?? null} activeModel="claude-sonnet-4-5" backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}} onPopoverCloseAutoFocus={() => {}} textareaRef={{ current: null }}
        onOpenFilePicker={onOpenFilePicker} onSend={async (txt, mentions) => { await sendMessage(sessionId, txt, mentions) }}
        onBackendSelect={() => {}} onIngestCandidates={async () => {}}
      />
    </TooltipProvider>
  )
}

beforeEach(async () => {
  vi.useRealTimers()
  localStorage.clear()
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  if (root) { await act(async () => { root!.unmount() }); root = null }
  host?.remove()
  host = null
  await act(async () => { await useAppStore.getState().disposeTransport() })
})

describe('W33B-UI: Campaign 2D Daemon SQLite Draft Persistence & Live/Demo Separation', () => {
  it('1. Live mode uses GetSessionDraft / SaveSessionDraft with 0 localStorage draft writes and guards stale hydration races', async () => {
    vi.useFakeTimers()
    const backing = new DemoTransport({ streamDelayMs: 0 })
    const live = createLiveClientProxy(backing)

    // Pre-seed stale Demo localStorage drafts to verify ZERO Demo draft bleed into Live mode!
    localStorage.setItem(`hexagon.w3.${PERSISTED_DRAFTS_KEY}`, JSON.stringify({ 'sess-1': 'STALE DEMO LEAK' }))
    localStorage.setItem(`hexagon.w3.${STASHED_DRAFTS_KEY}`, JSON.stringify({ 'sess-1': 'STALE STASH LEAK' }))

    const setItemSpy = vi.spyOn(Storage.prototype, 'setItem')
    const querySpy = vi.spyOn(live, 'query')
    const cmdSpy = vi.spyOn(live, 'command')

    await act(async () => {
      await useAppStore.getState().setClient(live)
      await useAppStore.getState().bootstrap()
    })

    const sessions = useAppStore.getState().sessions
    expect(sessions.length).toBeGreaterThanOrEqual(2)
    const sidA = sessions[0].session_id
    const sidB = sessions[1].session_id

    // Seed daemon draft on sidB and switch to sidB -> hydrated from daemon, NOT localStorage
    backing.seedDemoSessionDraft({
      session_id: sidB,
      text: 'Hydrated from SQLite daemon',
      stashed_text: 'Stashed on SQLite',
      attachments: [],
      updated_at_ms: Date.now(),
    })

    await act(async () => {
      await useAppStore.getState().selectSession(sidB)
    })

    expect(querySpy.mock.calls.some(([q]) => q.op === 'get_session_draft' && q.session_id === sidB)).toBe(true)
    expect(useAppStore.getState().draftsBySession[sidB]).toBe('Hydrated from SQLite daemon')
    expect(useAppStore.getState().stashedDraftBySession[sidB]).toBe('Stashed on SQLite')
    expect(useAppStore.getState().draftsBySession['sess-1']).toBeUndefined()

    // Edit & stash on sidB -> triggers SaveSessionDraft after 400ms debounce, 0 localStorage draft writes
    await act(async () => {
      useAppStore.getState().setSessionDraft(sidB, 'Edited live draft')
      useAppStore.getState().toggleStashDraft(sidB)
    })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    await flushMicrotasks()

    const saveCalls = cmdSpy.mock.calls.map(([c]) => c).filter((c): c is Extract<CommandRequest, { op: 'save_session_draft' }> => c.op === 'save_session_draft')
    expect(saveCalls.length).toBeGreaterThanOrEqual(1)
    expect(saveCalls[saveCalls.length - 1]).toMatchObject({
      session_id: sidB,
      text: 'Stashed on SQLite',
      stashed_text: 'Edited live draft',
    })

    // Concurrency race guard: slow GetSessionDraft response must NEVER overwrite newer local edit
    let resolveSlowDraft!: (v: Awaited<ReturnType<HexClient['query']>>) => void
    querySpy.mockImplementationOnce(async (req: QueryRequest) => {
      if (req.op === 'get_session_draft' && req.session_id === sidA) {
        return new Promise((resolve) => { resolveSlowDraft = resolve })
      }
      return backing.query(req)
    })
    const hydrationPromise = useAppStore.getState().hydrateSessionDraft(sidA)
    await act(async () => {
      useAppStore.getState().setSessionDraft(sidA, 'Fresh local edit during hydration')
    })
    resolveSlowDraft({
      op: 'session_draft',
      draft: { session_id: sidA, text: 'Stale server text', stashed_text: null, attachments: [], updated_at_ms: Date.now() },
    })
    await act(async () => { await hydrationPromise })
    expect(useAppStore.getState().draftsBySession[sidA]).toBe('Fresh local edit during hydration')

    // Assert ZERO localStorage writes to draft/stashed keys in Live mode
    const draftLsWrites = setItemSpy.mock.calls.filter(
      ([k]) => k.includes(PERSISTED_DRAFTS_KEY) || k.includes(STASHED_DRAFTS_KEY),
    )
    expect(draftLsWrites).toHaveLength(0)
  })

  it('2. Demo mode retains localStorage fallback across transport restart and never calls save_session_draft', async () => {
    const demo1 = new DemoTransport({ streamDelayMs: 0 })
    const cmdSpy = vi.spyOn(demo1, 'command')
    const querySpy = vi.spyOn(demo1, 'query')

    await act(async () => {
      await useAppStore.getState().setClient(demo1)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!

    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'Offline demo draft')
      useAppStore.getState().toggleStashDraft(sid)
      useAppStore.getState().setSessionDraft(sid, 'Active demo text')
    })

    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'save_session_draft')).toBe(false)
    expect(querySpy.mock.calls.some(([q]) => q.op === 'get_session_draft')).toBe(false)
    expect(localStorage.getItem(`hexagon.w3.${PERSISTED_DRAFTS_KEY}`)).toContain('Active demo text')
    expect(localStorage.getItem(`hexagon.w3.${STASHED_DRAFTS_KEY}`)).toContain('Offline demo draft')

    // Simulate reload / recreate with a brand-new DemoTransport -> restores both draft and stashed text
    const demo2 = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo2)
      await useAppStore.getState().bootstrap()
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Active demo text')
    expect(useAppStore.getState().stashedDraftBySession[sid]).toBe('Offline demo draft')
  })

  it('3. Debounces 400ms, sync-flushes on session switch without losing text, and guards 48 KiB combined budget inline', async () => {
    vi.useFakeTimers()
    const backing = new DemoTransport({ streamDelayMs: 0 })
    const live = createLiveClientProxy(backing)
    const cmdSpy = vi.spyOn(live, 'command')

    await act(async () => {
      await useAppStore.getState().setClient(live)
      await useAppStore.getState().bootstrap()
    })
    const [sA, sB] = useAppStore.getState().sessions
    const sidA = sA.session_id
    const sidB = sB.session_id
    const el = await renderNode(<ComposerHarness sessionId={sidA} />)

    // Type text and advance only 100ms -> SaveSessionDraft NOT yet fired
    await act(async () => {
      useAppStore.getState().setSessionDraft(sidA, 'Fast typed draft before switch')
    })
    await act(async () => { vi.advanceTimersByTime(100) })
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'save_session_draft')).toBe(false)

    // Immediately switch to sidB -> synchronous flush fires SaveSessionDraft for sidA with zero lost text!
    await act(async () => {
      await useAppStore.getState().selectSession(sidB)
    })
    const flushedCall = cmdSpy.mock.calls.find(
      ([c]) => c.op === 'save_session_draft' && c.session_id === sidA,
    )?.[0]
    expect(flushedCall && flushedCall.op === 'save_session_draft' && flushedCall.text).toBe('Fast typed draft before switch')

    // Switch back to sidA -> draft restored verbatim from daemon
    await act(async () => {
      await useAppStore.getState().selectSession(sidA)
    })
    expect(useAppStore.getState().draftsBySession[sidA]).toBe('Fast typed draft before switch')

    // Exceed 48 KiB combined budget (30 KiB text + 20 KiB stashed = 50 KiB > 49_152 B) -> inline warning, NO RPC, NO truncation
    cmdSpy.mockClear()
    const thirtyKb = 'a'.repeat(30 * 1024)
    const twentyKb = 'b'.repeat(20 * 1024)
    await act(async () => {
      useAppStore.setState((s) => ({
        stashedDraftBySession: { ...s.stashedDraftBySession, [sidA]: twentyKb },
      }))
      useAppStore.getState().setSessionDraft(sidA, thirtyKb)
    })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS + 50) })

    const warnEl = el.querySelector('[data-slot="draft-save-warning"]')
    expect(warnEl).not.toBeNull()
    expect(warnEl?.getAttribute('data-draft-warning-code')).toBe('combined_too_large')
    expect(useAppStore.getState().draftsBySession[sidA]).toHaveLength(30 * 1024)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'save_session_draft')).toBe(false)

    // Switch away to sidB and back to sidA -> over-budget local draft & warning MUST NOT be overwritten by stale server draft
    await act(async () => { await useAppStore.getState().selectSession(sidB) })
    await act(async () => { await useAppStore.getState().selectSession(sidA) })
    expect(useAppStore.getState().draftsBySession[sidA]).toHaveLength(30 * 1024)
    expect(useAppStore.getState().draftSaveWarningBySession[sidA]?.code).toBe('combined_too_large')
    expect(el.querySelector('[data-slot="draft-save-warning"]')).not.toBeNull()

    // Trim text back inside budget -> warning clears and autosave resumes
    await act(async () => {
      useAppStore.getState().setSessionDraft(sidA, 'Back within budget')
    })
    expect(el.querySelector('[data-slot="draft-save-warning"]')).toBeNull()
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    await flushMicrotasks()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'save_session_draft' && c.text === 'Back within budget')).toBe(true)
  })

  it('4. Renders missing attachment alert, retains missing ID across text edits until removed, redeems resend_token on send, and rehydrates newly staged tokens', async () => {
    vi.useFakeTimers()
    const backing = new DemoTransport({ streamDelayMs: 0 })
    const live = createLiveClientProxy(backing)
    const cmdSpy = vi.spyOn(live, 'command')
    const querySpy = vi.spyOn(live, 'query')

    await act(async () => {
      await useAppStore.getState().setClient(live)
      await useAppStore.getState().bootstrap()
    })
    const [sA, sB] = useAppStore.getState().sessions
    const sidA = sA.session_id
    const sidB = sB.session_id

    const intactId = demoSha256Hex('intact-spec-pdf')
    const missingId = demoSha256Hex('deleted-design-png')
    const seededDraft: SessionDraft = {
      session_id: sidB,
      text: 'Please review attached files',
      stashed_text: null,
      updated_at_ms: Date.now(),
      attachments: [
        {
          attachment_id: intactId,
          asset_kind: 'document',
          display_name: 'spec.md',
          mime_type: 'text/markdown',
          byte_len: 2048,
          missing: false,
        },
        {
          attachment_id: missingId,
          asset_kind: 'image',
          display_name: 'gone-screenshot.png',
          mime_type: 'image/png',
          byte_len: 4096,
          missing: true,
        },
      ],
    }
    backing.seedDemoSessionDraft(seededDraft)

    const reattachSpy = vi.fn()
    await act(async () => { await useAppStore.getState().selectSession(sidB) })
    const el = await renderNode(<ComposerHarness sessionId={sidB} onOpenFilePicker={reattachSpy} />)

    // Missing alert visible with filename + Re-attach + Remove buttons
    const alert = el.querySelector('[data-slot="missing-draft-attachments"]')
    expect(alert).not.toBeNull()
    expect(alert?.textContent).toContain('gone-screenshot.png')

    const missingRichId = `persisted-${missingId}`
    await act(async () => {
      el.querySelector<HTMLButtonElement>(`[data-missing-attachment-reattach="${missingRichId}"]`)!.click()
    })
    expect(reattachSpy).toHaveBeenCalledWith(false)

    // Editing text MUST retain missingId in retained_attachment_ids until user clicks Remove
    cmdSpy.mockClear()
    await act(async () => {
      useAppStore.getState().setSessionDraft(sidB, 'Please review attached files (edited)')
    })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    await flushMicrotasks()
    const retainSave = cmdSpy.mock.calls.find(([c]) => c.op === 'save_session_draft')?.[0]
    expect(retainSave && retainSave.op === 'save_session_draft' && retainSave.retained_attachment_ids).toEqual([
      intactId,
      missingId,
    ])

    // Explicit Remove drops missingId on next save
    cmdSpy.mockClear()
    await act(async () => {
      el.querySelector<HTMLButtonElement>(`[data-missing-attachment-remove="${missingRichId}"]`)!.click()
    })
    expect(el.querySelector('[data-slot="missing-draft-attachments"]')).toBeNull()
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    await flushMicrotasks()
    const afterRemoveSave = cmdSpy.mock.calls.find(([c]) => c.op === 'save_session_draft')?.[0]
    expect(afterRemoveSave && afterRemoveSave.op === 'save_session_draft' && afterRemoveSave.retained_attachment_ids).toEqual([intactId])

    // SendMessage sends intact attachment strictly via resend_token in attachment_tokens (zero spoofed file_ref)
    const intactAtt = useAppStore.getState().richAttachmentsBySession[sidB][0]
    expect(intactAtt.attachmentToken).toBeTruthy()
    cmdSpy.mockClear()
    await act(async () => {
      const ok = await useAppStore.getState().sendMessage(sidB)
      expect(ok).toBe(true)
    })
    const sendCall = cmdSpy.mock.calls.find(([c]) => c.op === 'send_message')?.[0]
    expect(sendCall && sendCall.op === 'send_message' && sendCall.attachment_tokens).toEqual([intactAtt.attachmentToken])
    expect(sendCall && sendCall.op === 'send_message' && sendCall.attachments).toHaveLength(0)

    // New staged attachment -> SaveSessionDraft consumes one-time token -> immediate GetSessionDraft rehydration mints resend_token
    await act(async () => { await useAppStore.getState().selectSession(sidA) })
    cmdSpy.mockClear()
    querySpy.mockClear()
    await act(async () => {
      await useAppStore.getState().pickNativeComposerAttachments(sidA)
      useAppStore.getState().setSessionDraft(sidA, 'Draft with fresh staged token')
    })
    const originalUploadToken = useAppStore.getState().richAttachmentsBySession[sidA][0].attachmentToken!
    expect(originalUploadToken).toBeTruthy()

    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    await flushMicrotasks()

    const tokenSaveCall = cmdSpy.mock.calls.find(([c]) => c.op === 'save_session_draft')?.[0]
    expect(tokenSaveCall && tokenSaveCall.op === 'save_session_draft' && tokenSaveCall.attachment_tokens).toEqual([originalUploadToken])
    expect(querySpy.mock.calls.some(([q]) => q.op === 'get_session_draft' && q.session_id === sidA)).toBe(true)

    const rehydratedAtt = useAppStore.getState().richAttachmentsBySession[sidA][0]
    expect(rehydratedAtt.persistedAttachmentId).toMatch(/^[0-9a-f]{64}$/)
    expect(rehydratedAtt.attachmentToken).toBeTruthy()
    expect(rehydratedAtt.attachmentToken).not.toBe(originalUploadToken)

    // Subsequent SendMessage succeeds using the rehydrated resend_token (never reuses consumed upload token!)
    cmdSpy.mockClear()
    await act(async () => {
      const ok = await useAppStore.getState().sendMessage(sidA)
      expect(ok).toBe(true)
    })
    const sendAfterRehydrate = cmdSpy.mock.calls.find(([c]) => c.op === 'send_message')?.[0]
    expect(sendAfterRehydrate && sendAfterRehydrate.op === 'send_message' && sendAfterRehydrate.attachment_tokens).toEqual([
      rehydratedAtt.attachmentToken,
    ])
  })
})

describe('W33B-UI: Guardian Approval Metadata, MCP Lazy Search Badge & Lifecycle Cleanup', () => {
  it('5. Renders all 3 Guardian sources and plain-text risk notes on approval cards without HTML injection', async () => {
    const sources: { source: GuardianReviewSource; expectedText: string }[] = [
      { source: 'deterministic_rule', expectedText: 'Deterministic rule' },
      { source: 'prewarmed_guardian', expectedText: 'Pre-warmed Guardian' },
      { source: 'fail_closed_fallback', expectedText: 'Fail-closed fallback' },
    ]
    const rawNote = '<script>alert("xss")</script> Shell pipeline touches workspace config'
    const receipts: ToolReceiptSummary[] = sources.map(({ source }, idx) => ({
      call_id: `call-g-${idx}`,
      tool_name: 'bash',
      tier: 'write_or_command_card',
      status: 'running',
      summary: 'Run guarded command',
      payload: {
        kind: 'approval',
        approval_id: `appr-g-${idx}`,
        tool_name: 'bash',
        target: 'rg TODO src | head',
        tier: 'l2',
        requires_host_approval_receipt: false,
        resolution: null,
        guardian_verdict: 'escalate_needs_you',
        guardian_source: source,
        guardian_risk_note: rawNote,
      },
    }))

    const el = await renderNode(
      <div className="flex flex-col gap-2">
        {receipts.map((r) => (
          <RichToolReceiptCard key={r.call_id} receipt={r} turnId="turn-g" sessionId="sess-g" />
        ))}
      </div>,
    )

    for (const { source, expectedText } of sources) {
      const badge = el.querySelector(`[data-guardian-source="${source}"]`)
      expect(badge).not.toBeNull()
      expect(badge?.textContent).toContain(expectedText)
    }
    const notes = el.querySelectorAll('[data-guardian-risk-note]')
    expect(notes).toHaveLength(3)
    expect(notes[0].textContent).toBe(rawNote)
    expect(el.querySelector('script')).toBeNull()
  })

  it('6. Renders MCP lazy_search_active badge with accessible formatted exposed_schema_bytes', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    demo.seedDemoMcpLazyState('mcp-github', true, 1_126)
    demo.seedDemoMcpLazyState('mcp-filesystem', false, null)

    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })

    const el = await renderNode(<ConnectorsMcpSkillsTab mode="mcp" />)
    const lazyBadge = el.querySelector('[data-mcp-lazy-badge="mcp-github"]')
    expect(lazyBadge).not.toBeNull()
    expect(lazyBadge?.getAttribute('aria-label')).toBeNull()
    expect(lazyBadge?.textContent).toContain('Lazy tool search')
    expect(lazyBadge?.textContent).toContain('1.1 KB')
    expect(el.querySelector('[data-mcp-lazy-badge="mcp-filesystem"]')).toBeNull()
  })

  it('7. Clears pending draft debounce timers & warnings on setClient and deleteSession with 0 stale client leaks', async () => {
    vi.useFakeTimers()
    const backing1 = new DemoTransport({ streamDelayMs: 0 })
    const live1 = createLiveClientProxy(backing1)
    const cmdSpy1 = vi.spyOn(live1, 'command')
    await act(async () => { await useAppStore.getState().setClient(live1); await useAppStore.getState().bootstrap() })
    const [s1, s2] = useAppStore.getState().sessions
    const [sid1, sid2] = [s1.session_id, s2.session_id]

    await act(async () => { useAppStore.getState().setSessionDraft(sid2, 'About to delete') })
    cmdSpy1.mockClear()
    await act(async () => { expect(await useAppStore.getState().deleteSession(sid2)).toBe(true) })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS + 100) })
    expect(cmdSpy1.mock.calls.some(([c]) => c.op === 'save_session_draft' && c.session_id === sid2)).toBe(false)

    await act(async () => { useAppStore.getState().setSessionDraft(sid1, 'Pending before client swap') })
    cmdSpy1.mockClear()
    await act(async () => { await useAppStore.getState().setClient(createLiveClientProxy(new DemoTransport({ streamDelayMs: 0 }))) })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS + 200) })
    expect(cmdSpy1.mock.calls.some(([c]) => c.op === 'save_session_draft')).toBe(false)
    expect(useAppStore.getState().draftSaveWarningBySession).toEqual({})
  })

  it('8. Serializes in-flight SaveSessionDraft, gates sendMessage on plain-text inFlightSave, and preserves stashed_text after Live send', async () => {
    vi.useFakeTimers()
    const backing = new DemoTransport({ streamDelayMs: 0 })
    const live = createLiveClientProxy(backing)
    let holdNextSave = false
    let releaseSave: (() => void) | null = null
    let inFlightSaves = 0
    let maxConcurrentSaves = 0
    const order: string[] = []
    const origCmd = live.command.bind(live)
    vi.spyOn(live, 'command').mockImplementation(async (req) => {
      if (req.op === 'save_session_draft') {
        inFlightSaves += 1
        maxConcurrentSaves = Math.max(maxConcurrentSaves, inFlightSaves)
        order.push(`save_start:${req.text}`)
        if (holdNextSave) {
          holdNextSave = false
          await new Promise<void>((r) => { releaseSave = r })
        }
        try { return await origCmd(req) } finally { inFlightSaves -= 1; order.push(`save_end:${req.text}`) }
      }
      if (req.op === 'send_message') order.push(`send:${req.text}`)
      return origCmd(req)
    })

    await act(async () => { await useAppStore.getState().setClient(live); await useAppStore.getState().bootstrap() })
    const [sA, sB] = useAppStore.getState().sessions
    const [sidA, sidB] = [sA.session_id, sB.session_id]

    // 1) Serialized single-flight: edit v1 (held) + edit v2 & flush -> max 1 concurrent save; release triggers follow-up v2
    holdNextSave = true
    await act(async () => { useAppStore.getState().setSessionDraft(sidA, 'v1') })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    expect(inFlightSaves).toBe(1)
    await act(async () => {
      useAppStore.getState().setSessionDraft(sidA, 'v2')
      void useAppStore.getState().flushPendingDraftSave(sidA)
    })
    expect(maxConcurrentSaves).toBe(1)
    await act(async () => { releaseSave?.(); releaseSave = null })
    await flushMicrotasks()
    expect(maxConcurrentSaves).toBe(1)
    expect(order).toContain('save_end:v2')

    // 2) sendMessage barrier waits for in-flight plain-text SaveSessionDraft before dispatching send_message
    order.length = 0
    holdNextSave = true
    await act(async () => { useAppStore.getState().setSessionDraft(sidA, 'v3-before-send') })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    const sendPromise = useAppStore.getState().sendMessage(sidA)
    await flushMicrotasks()
    expect(order).toEqual(['save_start:v3-before-send'])
    await act(async () => { releaseSave?.(); releaseSave = null; expect(await sendPromise).toBe(true) })
    expect(order).toEqual(['save_start:v3-before-send', 'save_end:v3-before-send', 'send:v3-before-send'])

    // 3) Live send preserves remaining stashed_text in daemon SQLite across session switch round-trip
    await act(async () => {
      useAppStore.getState().setSessionDraft(sidA, 'Keep stashed across send')
      useAppStore.getState().toggleStashDraft(sidA)
      useAppStore.getState().setSessionDraft(sidA, 'Main outgoing message')
    })
    await act(async () => { expect(await useAppStore.getState().sendMessage(sidA)).toBe(true) })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    await flushMicrotasks()
    await act(async () => { await useAppStore.getState().selectSession(sidB); await useAppStore.getState().selectSession(sidA) })
    expect(useAppStore.getState().draftsBySession[sidA]).toBe('')
    expect(useAppStore.getState().stashedDraftBySession[sidA]).toBe('Keep stashed across send')
  })
})
