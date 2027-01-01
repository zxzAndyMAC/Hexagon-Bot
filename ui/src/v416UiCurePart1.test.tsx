// V416 UI Cure Part 1 Regression Suite:
// - Group 1 (V415 §2 · INV-V415-SEC2): Eliminate ALL <a download> main-thread freezes in Tauri
//   (downloadSessionMarkdown, UsageAnalyticsTab, ConfigBackupPanel, enginesHelpers::triggerFileDownload).
// - Group 2 (V415 §4 · INV-V415-SEC4): Multi-segment turn_id live steer gates, TurnSteered(Injected)
//   live buffer reset & leading newline stripping, reconnect activeTurnIds baseline, strict committed_seq,
//   and ChatComposer bare key composerQueue.interruptAndSend -> composerQueue.interruptAndRequeue.
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  CanonicalSessionSnapshot,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import {
  DemoTransport,
  type ExportArtifactArgs,
  type ExportArtifactResult,
  type HexClient,
} from '@/transport'
import { triggerFileDownload } from '@/components/engines/enginesHelpers'
import { UsageAnalyticsTab } from '@/components/engines/UsageAnalyticsTab'
import { ConfigBackupPanel } from '@/components/settings/ConfigBackupPanel'
import { ChatMessageList } from '@/components/chat/ChatMessageList'
import { ChatView } from '@/components/views/ChatView'
import { ChatComposer } from '@/components/chat/ChatComposer'
import { TooltipProvider } from '@/components/ui/tooltip'
import { clearPersistedSessionScrollAnchors } from '@/hooks/useStickToBottom'
import type { ReactNode } from 'react'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return container
}

async function flushTicks(n = 3): Promise<void> {
  for (let i = 0; i < n; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

function makeTauriWrappedClient(
  base: DemoTransport,
  exportArtifact?: (args: ExportArtifactArgs) => Promise<ExportArtifactResult>,
): HexClient {
  return {
    mode: 'tauri',
    query: base.query.bind(base),
    command: base.command.bind(base),
    subscribe: base.subscribe.bind(base),
    unsubscribe: base.unsubscribe.bind(base),
    pickAndBindWorkspace: base.pickAndBindWorkspace.bind(base),
    getDaemonInstanceEpoch: base.getDaemonInstanceEpoch.bind(base),
    dispose: base.dispose.bind(base),
    setResyncHandler: base.setResyncHandler.bind(base),
    setHostErrorHandler: base.setHostErrorHandler.bind(base),
    setHostCommandAckHandler: base.setHostCommandAckHandler.bind(base),
    setWorkspaceBoundHandler: base.setWorkspaceBoundHandler.bind(base),
    ...(exportArtifact ? { exportArtifact } : {}),
  }
}

beforeEach(async () => {
  localStorage.clear()
  clearPersistedSessionScrollAnchors()
  await i18n.changeLanguage('en')
  demo = new DemoTransport()
  await useAppStore.getState().disposeTransport()
  useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  useAppStore.setState({ toasts: [] })
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = null
  delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
  await useAppStore.getState().disposeTransport()
  clearPersistedSessionScrollAnchors()
  localStorage.clear()
  vi.restoreAllMocks()
})

// =============================================================================
// Group 1 — V415 §2 (INV-V415-SEC2): Zero <a download> in Tauri Mode
// =============================================================================
describe('V416 Group 1 (V415 §2 · INV-V415-SEC2): Eliminate <a download> in Tauri', () => {
  it('routes downloadSessionMarkdown through client.exportArtifact in Tauri mode with 0 <a download>, 0 fake toast on cancel, and fail-closed when bridge missing', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const createObjectUrlSpy = vi.spyOn(URL, 'createObjectURL')
    const exportCalls: ExportArtifactArgs[] = []

    // 1. Saved === true -> calls exportArtifact({ kind: 'md' }), 0 Blob URL, 1 ok toast
    const tauriSaved = makeTauriWrappedClient(demo, async (args) => {
      exportCalls.push(args)
      return { saved: true, file_name: 'lecture-415.md', byte_len: args.content.length }
    })
    useAppStore.setState({ client: tauriSaved, toasts: [] })
    const savedRes = await useAppStore.getState().downloadSessionMarkdown(sid)
    expect(savedRes).not.toBeNull()
    expect(exportCalls).toHaveLength(1)
    expect(exportCalls[0].kind).toBe('md')
    expect(exportCalls[0].encoding).toBe('utf8')
    expect(createObjectUrlSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'ok')).toHaveLength(1)
    expect(useAppStore.getState().toasts[0]?.text).toContain('lecture-415.md')

    // 2. Saved === false (user cancelled NSSavePanel) -> 0 fake success toast, 0 Blob URL
    const tauriCancelled = makeTauriWrappedClient(demo, async () => ({ saved: false, byte_len: 0 }))
    useAppStore.setState({ client: tauriCancelled, toasts: [] })
    const cancelledRes = await useAppStore.getState().downloadSessionMarkdown(sid)
    expect(cancelledRes).toBeNull()
    expect(createObjectUrlSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'ok')).toHaveLength(0)

    // 3. Missing client.exportArtifact in Tauri -> fail-closed error toast, NEVER falls back to <a download>
    const tauriMissing = makeTauriWrappedClient(demo, undefined)
    useAppStore.setState({ client: tauriMissing, toasts: [] })
    const missingRes = await useAppStore.getState().downloadSessionMarkdown(sid)
    expect(missingRes).toBeNull()
    expect(createObjectUrlSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'err')).toBe(true)

    // 4. Demo/Web mode retains Blob download fallback
    useAppStore.setState({ client: demo, toasts: [] })
    const demoRes = await useAppStore.getState().downloadSessionMarkdown(sid)
    expect(demoRes).not.toBeNull()
    expect(createObjectUrlSpy).toHaveBeenCalledTimes(1)
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'ok')).toHaveLength(1)
  })

  it('routes UsageAnalyticsTab CSV/JSON and ConfigBackupPanel JSON through exportArtifactFile in Tauri mode with 0 duplicate toasts and 0 fake toast on cancel', async () => {
    const createObjectUrlSpy = vi.spyOn(URL, 'createObjectURL')
    const exportCalls: ExportArtifactArgs[] = []
    let nextSaved = true
    const tauriClient = makeTauriWrappedClient(demo, async (args) => {
      exportCalls.push(args)
      return nextSaved
        ? { saved: true, file_name: args.filenameSuggested, byte_len: args.content.length }
        : { saved: false, byte_len: 0 }
    })
    useAppStore.setState({ client: tauriClient, toasts: [] })

    // UsageAnalyticsTab CSV save & JSON cancel
    const usageEl = await mountNode(<UsageAnalyticsTab />)
    await act(async () => {
      usageEl.querySelector<HTMLButtonElement>('[data-export-csv]')!.click()
    })
    await flushTicks()
    expect(exportCalls).toHaveLength(1)
    expect(exportCalls[0].kind).toBe('csv')
    expect(createObjectUrlSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'ok')).toHaveLength(1)

    nextSaved = false
    useAppStore.setState({ toasts: [] })
    await act(async () => {
      usageEl.querySelector<HTMLButtonElement>('[data-export-json]')!.click()
    })
    await flushTicks()
    expect(exportCalls).toHaveLength(2)
    expect(exportCalls[1].kind).toBe('json')
    expect(createObjectUrlSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'ok')).toHaveLength(0)

    // ConfigBackupPanel JSON save (exactly 1 ok toast) & cancel (0 ok toast)
    nextSaved = true
    useAppStore.setState({ toasts: [] })
    const backupEl = await mountNode(<ConfigBackupPanel />)
    await act(async () => {
      backupEl.querySelector<HTMLButtonElement>('[data-backup-export-btn]')!.click()
    })
    await flushTicks()
    expect(exportCalls).toHaveLength(3)
    expect(exportCalls[2].kind).toBe('json')
    expect(createObjectUrlSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'ok')).toHaveLength(1)

    nextSaved = false
    useAppStore.setState({ toasts: [] })
    await act(async () => {
      backupEl.querySelector<HTMLButtonElement>('[data-backup-export-btn]')!.click()
    })
    await flushTicks()
    expect(exportCalls).toHaveLength(4)
    expect(createObjectUrlSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'ok')).toHaveLength(0)
  })

  it('triggerFileDownload fails-closed in Tauri environment and remains functional in Demo/Web', () => {
    const createObjectUrlSpy = vi.spyOn(URL, 'createObjectURL')
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {}
    triggerFileDownload('blocked.json', 'application/json', '{"a":1}')
    expect(createObjectUrlSpy).not.toHaveBeenCalled()

    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
    triggerFileDownload('web-ok.json', 'application/json', '{"a":1}')
    expect(createObjectUrlSpy).toHaveBeenCalledTimes(1)
  })
})

// =============================================================================
// Group 2 — V415 §4 (INV-V415-SEC4): Multi-Segment Live Steer & Bare Key Cure
// =============================================================================
describe('V416 Group 2 (V415 §4 · INV-V415-SEC4): Multi-Segment turn_id Steer Gates & Composer Key', () => {
  it('keeps streaming LiveTurnMessageItem visible in ChatMessageList and ChatView even when pre-steer seq=2 shares the same turn_id', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const snap = useAppStore.getState().snapshots[sid]!
    const turnId = 'turn-steer-seg-1'
    const entries: TimelineEntry[] = [
      {
        seq: 1,
        session_id: sid,
        timestamp_ms: 1000,
        kind: { kind: 'user_message', text: 'Write a 30-day moon rover diary', mentions: [], attachments: [] },
      },
      {
        seq: 2,
        session_id: sid,
        timestamp_ms: 2000,
        kind: {
          kind: 'assistant_message',
          turn_id: turnId,
          bot_id: 'bot-architect',
          attempt_epoch: 1,
          backend_id: 'codex',
          model_id: 'gpt-5',
          text: 'Day 1: rover landed safely.',
          interrupted: true,
          tool_receipts: [],
        },
      },
      {
        seq: 3,
        session_id: sid,
        timestamp_ms: 3000,
        kind: {
          kind: 'user_message',
          text: 'Add a small brass bell on the wheel.',
          mentions: [],
          attachments: [],
          steered_turn_id: turnId,
        },
      },
    ]
    const liveTurn = {
      session_id: sid,
      turn_id: turnId,
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      last_seq: 10,
      backend_id: 'codex',
      model_id: 'gpt-5',
      text: 'Day 31: the small brass bell chimed across the crater.',
      reasoning: '',
      reasoning_elapsed_ms: 0,
      live_tok_per_sec: null,
      tool_receipts: [],
      status: 'streaming' as const,
      error: null,
    }

    const listEl = await mountNode(
      <ChatMessageList
        sessionId={sid}
        entries={entries}
        liveTurn={liveTurn}
        isGroupChat={false}
        bots={useAppStore.getState().bots}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        highlightedSeq={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
        onOpenFile={() => {}}
        onResolveApproval={async () => {}}
      />,
    )
    const liveNode = listEl.querySelector('[data-slot="live-turn"]')
    expect(liveNode).not.toBeNull()
    expect(liveNode?.textContent).toContain('small brass bell')
    expect(listEl.querySelector('[data-entry-seq="2"]')?.textContent).toContain('Day 1: rover landed safely.')

    // Verify ChatView also keeps streaming liveTurn visible when seq=2 shares turn_id
    useAppStore.setState({
      snapshots: {
        ...useAppStore.getState().snapshots,
        [sid]: { ...snap, entries, head_seq: 3 },
      },
      liveTurns: { ...useAppStore.getState().liveTurns, [sid]: liveTurn },
      liveTurnsBySession: { [sid]: { [turnId]: liveTurn } },
    })
    const viewEl = await mountNode(<ChatView />)
    expect(viewEl.querySelector('[data-slot="live-turn"]')?.textContent).toContain('small brass bell')

    // Once status switches to 'completed', persisted seq hides duplicate liveTurn
    const completedTurn = { ...liveTurn, status: 'completed' as const }
    await act(async () => {
      useAppStore.setState({
        liveTurns: { ...useAppStore.getState().liveTurns, [sid]: completedTurn },
        liveTurnsBySession: { [sid]: { [turnId]: completedTurn } },
      })
    })
    await flushTicks()
    expect(viewEl.querySelector('[data-slot="live-turn"]')).toBeNull()
  })

  it('clears liveTurn.text on TurnSteered(Injected), advances last_seq, strips synthetic leading newlines on post-steer text, and preserves internal paragraphs', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const turnId = 'turn-steer-live-buf'
    const refreshSpy = vi
      .spyOn(useAppStore.getState(), 'refreshSessionSnapshot')
      .mockResolvedValue(useAppStore.getState().snapshots[sid] ?? null)

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: turnId,
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      seq: 1,
      backend_id: 'codex',
      model_id: 'gpt-5',
      timestamp_ms: Date.now() + 1000,
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      seq: 2,
      delta: 'Pre-steer unfinished sentence',
    })
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('Pre-steer unfinished sentence')

    // Inject steer at seq=5 -> liveTurn.text clears to '' and last_seq advances to 5
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_steered',
      session_id: sid,
      turn_id: turnId,
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      seq: 5,
      disposition: 'injected',
      preview: 'Add a brass bell',
      timestamp_ms: 1200,
    })
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('')
    expect(useAppStore.getState().liveTurns[sid]?.last_seq).toBe(5)
    expect(refreshSpy).toHaveBeenCalledWith(sid)

    // Synthetic leading newlines across split chunks are stripped cleanly
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      seq: 6,
      delta: '\n\n',
    })
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('')

    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      seq: 7,
      delta: '\nDay 31: brass bell chimed.',
    })
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('Day 31: brass bell chimed.')

    // Subsequent internal paragraph newlines remain intact
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: sid,
      turn_id: turnId,
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      seq: 8,
      delta: '\n\nDay 32: clear horizon.',
    })
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('Day 31: brass bell chimed.\n\nDay 32: clear horizon.')
  })

  it('excludes activeTurnIds from committedTurnIds on reconnect baseline and strictly matches committed_seq in turn_completed', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const snap = useAppStore.getState().snapshots[sid]!
    const turnId = 'turn-steer-reconnect'
    const midSteerSnap: CanonicalSessionSnapshot = {
      ...snap,
      head_seq: 3,
      summary: { ...snap.summary, is_running: true, updated_at_ms: 3000 },
      active_turns: [
        {
          turn_id: turnId,
          bot_id: 'bot-architect',
          attempt_epoch: 1,
          backend_id: 'codex',
          model_id: 'gpt-5',
          state: 'streaming',
          started_at_ms: 1000,
        },
      ],
      entries: [
        {
          seq: 1,
          session_id: sid,
          timestamp_ms: 1000,
          kind: { kind: 'user_message', text: 'Start story', mentions: [], attachments: [] },
        },
        {
          seq: 2,
          session_id: sid,
          timestamp_ms: 2000,
          kind: {
            kind: 'assistant_message',
            turn_id: turnId,
            bot_id: 'bot-architect',
            attempt_epoch: 1,
            backend_id: 'codex',
            model_id: 'gpt-5',
            text: 'Pre-steer segment',
            interrupted: true,
            tool_receipts: [],
          },
        },
        {
          seq: 3,
          session_id: sid,
          timestamp_ms: 2500,
          kind: {
            kind: 'user_message',
            text: 'Steer now',
            mentions: [],
            attachments: [],
            steered_turn_id: turnId,
          },
        },
      ],
    }

    // Record reconnect baseline while turnId is still active with pre-steer seq=2 already persisted
    useAppStore.getState().reconcileSessionQueueAfterSnapshot(sid, midSteerSnap, {
      recordInitialHeadSeq: true,
      autoDrain: false,
    })
    expect(useAppStore.getState().isStaleReplayedTurnStarted(sid, turnId, 2000)).toBe(false)
    expect(useAppStore.getState().isStaleReplayedTurnCompleted(sid, turnId, 4)).toBe(false)
    expect(useAppStore.getState().isStaleReplayedTurnCompleted(sid, turnId, null)).toBe(false)
    expect(useAppStore.getState().isStaleReplayedTurnCompleted(sid, turnId, 2)).toBe(true)

    // Verify turn_completed with committed_seq=4 retries snapshot fetch if first snapshot only has seq=2
    const finalSnap: CanonicalSessionSnapshot = {
      ...midSteerSnap,
      head_seq: 4,
      summary: { ...midSteerSnap.summary, is_running: false, updated_at_ms: 4000 },
      active_turns: [],
      entries: [
        ...midSteerSnap.entries,
        {
          seq: 4,
          session_id: sid,
          timestamp_ms: 4000,
          kind: {
            kind: 'assistant_message',
            turn_id: turnId,
            bot_id: 'bot-architect',
            attempt_epoch: 1,
            backend_id: 'codex',
            model_id: 'gpt-5',
            text: 'Post-steer final segment',
            interrupted: false,
            tool_receipts: [],
          },
        },
      ],
    }
    const refreshSpy = vi
      .spyOn(useAppStore.getState(), 'refreshSessionSnapshot')
      .mockResolvedValueOnce(midSteerSnap)
      .mockResolvedValueOnce(finalSnap)

    const activeSlot = {
      session_id: sid,
      turn_id: turnId,
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      last_seq: 5,
      backend_id: 'codex',
      model_id: 'gpt-5',
      text: 'Post-steer live text',
      reasoning: '',
      reasoning_elapsed_ms: 0,
      live_tok_per_sec: null,
      tool_receipts: [],
      status: 'streaming' as const,
      error: null,
    }
    useAppStore.setState({
      snapshots: { ...useAppStore.getState().snapshots, [sid]: midSteerSnap },
      liveTurns: { ...useAppStore.getState().liveTurns, [sid]: activeSlot },
      liveTurnsBySession: { [sid]: { [turnId]: activeSlot } },
    })

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_completed',
      session_id: sid,
      turn_id: turnId,
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      seq: 10,
      committed_seq: 4,
      active_generation_ms: 2000,
      output_tokens: 42,
      live_tok_per_sec: 21,
    })
    await flushTicks(5)
    expect(refreshSpy).toHaveBeenCalledTimes(2)
  })

  it('renders localized composerQueue.interruptAndRequeue (zero bare composerQueue.interruptAndSend) on cancel_and_requeue backend', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const existingBackend = useAppStore.getState().backends[0]!
    const cancelBackend: AgentBackendStatus = {
      ...existingBackend,
      backend_id: 'claude-cancel-only',
      display_name: 'Claude Stream',
      steer_capability: 'cancel_and_requeue',
    }
    const streamingTurn = {
      session_id: sid,
      turn_id: 'turn-cancel-requeue-1',
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      last_seq: 2,
      backend_id: 'claude-cancel-only',
      model_id: 'claude-sonnet',
      text: 'Working...',
      reasoning: '',
      reasoning_elapsed_ms: 0,
      live_tok_per_sec: null,
      tool_receipts: [],
      status: 'streaming' as const,
      error: null,
    }
    useAppStore.setState({
      backends: [cancelBackend, ...useAppStore.getState().backends],
      liveTurns: { ...useAppStore.getState().liveTurns, [sid]: streamingTurn },
      liveTurnsBySession: { [sid]: { [streamingTurn.turn_id]: streamingTurn } },
      draftsBySession: { ...useAppStore.getState().draftsBySession, [sid]: 'Change direction now' },
    })

    const composerProps = {
      sessionId: sid,
      mac: true,
      isTauriMode: false,
      liveTurnActive: true,
      workspace: { kind: 'unbound' as const },
      observedWorkspacePaths: [],
      activeGroup: null,
      activeGroupMembers: [],
      activeBackend: cancelBackend,
      activeModel: 'claude-sonnet',
      backendPopoverOpen: false,
      onBackendPopoverOpenChange: () => {},
      onPopoverCloseAutoFocus: () => {},
      textareaRef: { current: null },
      onOpenFilePicker: () => {},
      onSend: async () => {},
      onBackendSelect: () => {},
      onIngestCandidates: async () => {},
    }

    await act(async () => {
      await i18n.changeLanguage('en')
    })
    const elEn = await mountNode(<ChatComposer {...composerProps} />)
    const btnEn = elEn.querySelector<HTMLButtonElement>('[data-composer-interrupt-steer-btn]')
    expect(btnEn).not.toBeNull()
    expect(btnEn?.getAttribute('aria-label')).toBe('Interrupt & Requeue')
    expect(btnEn?.textContent).not.toContain('composerQueue.interruptAndSend')

    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const elZh = await mountNode(<ChatComposer {...composerProps} />)
    const btnZh = elZh.querySelector<HTMLButtonElement>('[data-composer-interrupt-steer-btn]')
    expect(btnZh?.getAttribute('aria-label')).toBe('中断重发')
    expect(btnZh?.textContent).not.toContain('composerQueue.interruptAndSend')
  })
})
