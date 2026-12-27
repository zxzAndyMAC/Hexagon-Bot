// W33B-UI Round-1 Audit Regression Suite (<= 250L, 0 React act() warnings):
// B1: In-flight deletion of newly staged attachment does not resurrect, revokes ObjectURL, and triggers follow-up SaveSessionDraft.
// B2: Transient SaveSessionDraft failure marks session unsynced, blocks stale hydration on sidA -> sidB -> sidA, and flushes cleanly on retry.
// N1: ChatView treats missingOnDisk-only attachments as non-sendable (no submit on empty text; enqueues text during liveTurn).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { CommandRequest } from '@hexagon/protocol-ts'
import { ChatView } from '@/components/views/ChatView'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException, type HexClient } from '@/transport/client'
import { demoSha256Hex } from '@/transport/demoW3Seed'
import { DRAFT_DEBOUNCE_MS } from '@/stores/draftPersistence'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null

function createLiveProxy(backing: DemoTransport): HexClient {
  return {
    mode: 'tauri',
    query: (r) => backing.query(r),
    command: (r) => backing.command(r),
    nativeCommand: (r) => backing.command(r),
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
    subscribe: (t, h, o) => backing.subscribe(t, h, o),
    unsubscribe: (id) => backing.unsubscribe(id),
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

async function flushMicrotasks(ticks = 8): Promise<void> {
  for (let i = 0; i < ticks; i += 1) {
    await act(async () => { await Promise.resolve() })
  }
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

describe('W33B-UI Round-1 Audit Regressions (B1, B2, N1)', () => {
  it('B1: never resurrects a newly staged attachment deleted in flight, revokes local preview ObjectURL, and sync-clears daemon SQLite', async () => {
    vi.useFakeTimers()
    const backing = new DemoTransport({ streamDelayMs: 0 })
    const live = createLiveProxy(backing)
    const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})
    let releaseGetDraft: (() => void) | null = null
    let holdNextGetDraft = false
    const origQuery = live.query.bind(live)
    vi.spyOn(live, 'query').mockImplementation(async (req) => {
      if (req.op === 'get_session_draft' && holdNextGetDraft) {
        holdNextGetDraft = false
        await new Promise<void>((r) => { releaseGetDraft = r })
      }
      return origQuery(req)
    })
    const cmdSpy = vi.spyOn(live, 'command')

    await act(async () => { await useAppStore.getState().setClient(live); await useAppStore.getState().bootstrap() })
    const sid = useAppStore.getState().activeSessionId!

    // Part A: stage new attachment with previewDataUrl, trigger SaveSessionDraft, delete in flight before GetSessionDraft resolves
    await act(async () => { await useAppStore.getState().pickNativeComposerAttachments(sid) })
    const stagedId = useAppStore.getState().richAttachmentsBySession[sid][0].id
    await act(async () => {
      useAppStore.setState((s) => ({
        richAttachmentsBySession: {
          ...s.richAttachmentsBySession,
          [sid]: s.richAttachmentsBySession[sid].map((a) => ({ ...a, previewDataUrl: 'blob:in-flight-deleted' })),
        },
      }))
    })
    holdNextGetDraft = true
    cmdSpy.mockClear()
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    await flushMicrotasks()
    expect(releaseGetDraft).not.toBeNull()

    // User removes the newly staged attachment while SaveSessionDraft/GetSessionDraft is still in flight
    await act(async () => { useAppStore.getState().removeRichAttachment(sid, stagedId) })
    expect(revokeSpy).toHaveBeenCalledWith('blob:in-flight-deleted')

    await act(async () => { releaseGetDraft?.(); releaseGetDraft = null })
    await flushMicrotasks()

    // Attachment MUST NOT resurrect, and follow-up SaveSessionDraft MUST have cleared daemon SQLite!
    expect(useAppStore.getState().richAttachmentsBySession[sid]).toHaveLength(0)
    const saveCalls = cmdSpy.mock.calls.map(([c]) => c).filter((c): c is Extract<CommandRequest, { op: 'save_session_draft' }> => c.op === 'save_session_draft')
    expect(saveCalls.length).toBeGreaterThanOrEqual(2)
    expect(saveCalls[saveCalls.length - 1].attachment_tokens).toBeUndefined()
    expect(saveCalls[saveCalls.length - 1].retained_attachment_ids).toBeUndefined()
    const finalDraft = await backing.query({ op: 'get_session_draft', session_id: sid })
    expect(finalDraft.op === 'session_draft' && finalDraft.draft).toBeNull()

    // Part B: normal replacement (not deleted in flight) revokes the replaced staged item's ObjectURL
    revokeSpy.mockClear()
    await act(async () => { await useAppStore.getState().pickNativeComposerAttachments(sid) })
    await act(async () => {
      useAppStore.setState((s) => ({
        richAttachmentsBySession: {
          ...s.richAttachmentsBySession,
          [sid]: s.richAttachmentsBySession[sid].map((a) => ({ ...a, previewDataUrl: 'blob:replaced-on-hydrate' })),
        },
      }))
    })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    await flushMicrotasks()
    expect(useAppStore.getState().richAttachmentsBySession[sid][0]?.persistedAttachmentId).toMatch(/^[0-9a-f]{64}$/)
    expect(revokeSpy).toHaveBeenCalledWith('blob:replaced-on-hydrate')
  })

  it('B2: preserves unsynced local draft across sidA -> sidB -> sidA after transient SaveSessionDraft failure and retries on flush', async () => {
    vi.useFakeTimers()
    const backing = new DemoTransport({ streamDelayMs: 0 })
    const live = createLiveProxy(backing)
    let failSaves = true
    const origCmd = live.command.bind(live)
    const cmdSpy = vi.spyOn(live, 'command').mockImplementation(async (req) => {
      if (req.op === 'save_session_draft' && failSaves) {
        throw new ProtocolErrorException({ code: 'backend_unavailable', message: 'Transient SQLite busy', retryable: true, recovery_action: { kind: 'retry' } })
      }
      return origCmd(req)
    })

    await act(async () => { await useAppStore.getState().setClient(live); await useAppStore.getState().bootstrap() })
    const [sA, sB] = useAppStore.getState().sessions
    const [sidA, sidB] = [sA.session_id, sB.session_id]

    await act(async () => { useAppStore.getState().setSessionDraft(sidA, 'Unsynced critical notes') })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    await flushMicrotasks()

    // Switch sidA -> sidB -> sidA while daemon still fails: local unsynced draft MUST NOT be wiped by empty daemon draft
    await act(async () => { await useAppStore.getState().selectSession(sidB) })
    await act(async () => { await useAppStore.getState().selectSession(sidA) })
    expect(useAppStore.getState().draftsBySession[sidA]).toBe('Unsynced critical notes')

    // Daemon recovers: flushPendingDraftSave retries save, persists to daemon, and clears unsynced state
    failSaves = false
    cmdSpy.mockClear()
    await act(async () => { await useAppStore.getState().flushPendingDraftSave(sidA) })
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'save_session_draft' && c.session_id === sidA && c.text === 'Unsynced critical notes')).toBe(true)

    const persisted = await backing.query({ op: 'get_session_draft', session_id: sidA })
    expect(persisted.op === 'session_draft' && persisted.draft?.text).toBe('Unsynced critical notes')

    // Now switching away and back hydrates cleanly from daemon (unsynced flag was cleared)
    backing.seedDemoSessionDraft({ session_id: sidA, text: 'Daemon updated after sync', stashed_text: null, attachments: [], updated_at_ms: Date.now() })
    await act(async () => { await useAppStore.getState().selectSession(sidB) })
    await act(async () => { await useAppStore.getState().selectSession(sidA) })
    expect(useAppStore.getState().draftsBySession[sidA]).toBe('Daemon updated after sync')
  })

  it('N1: ChatView ignores missingOnDisk-only attachments on empty submit and enqueues text during active liveTurn', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => { await useAppStore.getState().setClient(demo); await useAppStore.getState().bootstrap() })
    const sid = useAppStore.getState().activeSessionId!

    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    await act(async () => { root!.render(<TooltipProvider delayDuration={0}><ChatView macOverride={false} /></TooltipProvider>) })

    const missingAttId = demoSha256Hex('missing-n1-file')
    await act(async () => {
      useAppStore.getState().addRichAttachments(sid, [{
        id: `persisted-${missingAttId}`, kind: 'file', assetKind: 'document', label: 'missing.txt', fileName: 'missing.txt',
        detail: '1 KB', content: '', mimeType: 'text/plain', sizeBytes: 1024, persistedAttachmentId: missingAttId, missingOnDisk: true,
      }])
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started', session_id: sid, turn_id: 'turn-n1', bot_id: 'bot-architect',
        attempt_epoch: 1, backend_id: 'claude-code', model_id: 'claude-sonnet-4-5', seq: 50, timestamp_ms: Date.now(),
      })
    })

    const textarea = host.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    cmdSpy.mockClear()

    // Case 1: only missingOnDisk attachment + empty text -> Enter MUST NOT submit or enqueue
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    await flushMicrotasks()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message')).toBe(false)
    expect(useAppStore.getState().queuedMessagesBySession[sid] ?? []).toHaveLength(0)

    // Case 2: missingOnDisk attachment + text during streaming liveTurn -> routes via enqueueComposerMessage (NOT send_message)
    await act(async () => { useAppStore.getState().setSessionDraft(sid, 'Queued despite missing alert') })
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    await flushMicrotasks()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message')).toBe(false)
    expect(useAppStore.getState().queuedMessagesBySession[sid]?.map((m) => m.text)).toEqual(['Queued despite missing alert'])
  })

  it('P2-C: uses 250ms debounce, zero localStorage draft reads/writes in Live mode, ignores self window_id echo, and surfaces base_revision CAS conflicts', async () => {
    expect(DRAFT_DEBOUNCE_MS).toBe(250)
    vi.useFakeTimers()
    const backing = new DemoTransport({ streamDelayMs: 0 })
    const live = createLiveProxy(backing)
    const setItemSpy = vi.spyOn(Storage.prototype, 'setItem')
    const getItemSpy = vi.spyOn(Storage.prototype, 'getItem')
    const querySpy = vi.spyOn(live, 'query')
    const cmdSpy = vi.spyOn(live, 'command')

    await act(async () => {
      await useAppStore.getState().setClient(live)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!
    const selfWindowId = useAppStore.getState().selfWindowId
    expect(selfWindowId).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/)

    setItemSpy.mockClear()
    getItemSpy.mockClear()
    cmdSpy.mockClear()

    // Typing triggers SaveSessionDraft at 250ms with base_revision & window_id and ZERO localStorage draft access
    await act(async () => { useAppStore.getState().setSessionDraft(sid, 'Live SQLite draft v1') })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS - 1) })
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'save_session_draft')).toBe(false)

    await act(async () => { vi.advanceTimersByTime(1) })
    await flushMicrotasks()

    const saveCall = cmdSpy.mock.calls.find(([c]) => c.op === 'save_session_draft')?.[0]
    expect(saveCall && saveCall.op === 'save_session_draft' && saveCall.base_revision).toBe(0)
    expect(saveCall && saveCall.op === 'save_session_draft' && saveCall.window_id).toBe(selfWindowId)
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(1)

    const draftStorageWrites = setItemSpy.mock.calls.filter(([k]) => k.includes('persistedSessionDrafts') || k.includes('stashedDraftBySession'))
    const draftStorageReads = getItemSpy.mock.calls.filter(([k]) => k.includes('persistedSessionDrafts') || k.includes('stashedDraftBySession'))
    expect(draftStorageWrites).toHaveLength(0)
    expect(draftStorageReads).toHaveLength(0)

    // Echo filter: session_draft_updated from selfWindowId MUST NOT trigger re-hydration
    querySpy.mockClear()
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'session_draft_updated',
        session_id: sid,
        revision: 1,
        writer_window_id: selfWindowId,
        updated_at_ms: Date.now(),
        cleared: false,
        seq: 101,
      })
    })
    await flushMicrotasks()
    expect(querySpy.mock.calls.some(([q]) => q.op === 'get_session_draft')).toBe(false)

    // Another window writes revision 2 -> local save using stale base_revision=1 returns SessionDraftConflict without dropping local text!
    const otherWindowId = '0194f000-0000-7000-8000-00000000abcd'
    backing.p2c.simulateExternalWindowDraftUpdate(sid, 'Updated in window B', otherWindowId)
    await act(async () => { useAppStore.getState().setSessionDraft(sid, 'Local conflicting edit in window A') })
    await act(async () => { vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS) })
    await flushMicrotasks()

    expect(useAppStore.getState().draftsBySession[sid]).toBe('Local conflicting edit in window A')
    expect(useAppStore.getState().draftConflictBySession[sid]?.server_revision).toBe(2)
    expect(useAppStore.getState().draftConflictBySession[sid]?.server_text).toBe('Updated in window B')

    // Resolving conflict with concat_both saves cleanly against server_revision=2 -> revision 3!
    await act(async () => {
      await useAppStore.getState().resolveDraftConflict(sid, 'concat_both')
    })
    await flushMicrotasks()
    expect(useAppStore.getState().draftConflictBySession[sid]).toBeNull()
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Updated in window B\n\nLocal conflicting edit in window A')
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(3)
  })
})
