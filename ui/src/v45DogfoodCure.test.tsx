// V45-UI Comprehensive Dogfood Cure Regression Suite (INV-V45-04..14 + msg_976e4c0b89af).
// Covers queue self-lock, multi-turn liveTurnsBySession, ActiveRuns background auto-drain,
// SQLite draft queue persistence & warm-restart safety, browser screencast recovery & 3-state lamp,
// humanized VisualOverlayCanvas errors, out-of-workspace file:// guard & pair-only preview IPC,
// system vs user rejection attribution, Emoji avatar resolution, UnifiedThreadsView keyboard
// isolation, Chinese hiring helpers, Offline demo deprioritization, and 7-locale hygiene.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  Bot,
  CanonicalSessionSnapshot,
  CommandRequest,
  CommandResponse,
  FallbackChain,
  QueryRequest,
  QueryResponse,
  SessionId,
  SessionSummary,
  TimelineEntry,
  UnifiedThreadRow,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException, TauriTransport, type HexClient } from '@/transport'
import { canAutoDrainAfterSnapshot, hasUnresolvedTrailingFailure } from '@/stores/activeRunsSlice'
import { validateDraftForSave } from '@/stores/draftPersistence'
import {
  formatBotDisplayNameForUi,
  pickPreferredDefaultBot,
} from '@/stores/streamDeltaCoalescer'
import { detectPassiveHiringSuggestion } from '@/lib/hiringHelpers'
import {
  formatProtocolErrorMessage,
  localizeAssistantRejectionText,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import { resolveEntityAvatarMeta } from '@/lib/useResolvedAvatar'
import { readInlineReceiptContent } from '@/components/artifacts/inlineArtifactPool'
import { MarkdownBody } from '@/components/MarkdownBody'
import { ComposerQueueBar } from '@/components/chat/ComposerQueueBar'
import { VisualOverlayCanvas } from '@/components/browser/VisualOverlayCanvas'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { UnifiedThreadsView } from '@/components/views/UnifiedThreadsView'
import { AvatarSetupDialog } from '@/components/ui/AvatarSetupDialog'
import { TooltipProvider } from '@/components/ui/tooltip'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null

async function mountNode(node: ReactNode): Promise<HTMLElement> {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return host
}

async function flushMicrotasks(): Promise<void> {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
    await new Promise((r) => setTimeout(r, 0))
  })
}

function makeSessionSummary(
  sid: SessionId,
  overrides: Partial<SessionSummary> = {},
): SessionSummary {
  return {
    session_id: sid,
    host_id: { kind: 'local_host' },
    title: 'V45 Test Session',
    target: { kind: 'direct_bot', bot_id: 'bot-real' },
    workspace: { kind: 'unbound' },
    last_seq: 1,
    is_running: false,
    active_cua_state: null,
    created_at_ms: 1_700_000_000_000,
    updated_at_ms: 1_700_000_000_000,
    pinned: false,
    archived: false,
    is_instant: false,
    has_needs_you: false,
    permission_mode: 'controlled_approval',
    ...overrides,
  }
}

function makeSnapshot(
  sid: SessionId,
  overrides: Partial<CanonicalSessionSnapshot> = {},
): CanonicalSessionSnapshot {
  return {
    summary: makeSessionSummary(sid, overrides.summary),
    from_seq: overrides.from_seq ?? 0,
    entries: overrides.entries ?? [],
    head_seq: overrides.head_seq ?? 1,
    truncated: overrides.truncated ?? false,
    active_turns: overrides.active_turns ?? [],
    active_cua: null,
    context_usage: null,
    proposed_plans: [],
  }
}

function makeDraftSavedAck(
  sessionId: SessionId,
  revision = 1,
  updatedAtMs = 100,
): CommandResponse {
  return {
    op: 'session_draft_saved',
    session_id: sessionId,
    updated_at_ms: updatedAtMs,
    attachment_count: 0,
    cleared: false,
    revision,
  }
}

function makeMessageAcceptedAck(sessionId: SessionId, seq = 2): CommandResponse {
  return {
    op: 'message_accepted',
    session_id: sessionId,
    user_entry_seq: seq,
    dispatched_turn_ids: [`turn-${seq}`],
  }
}

function createLiveMockClient(handlers: {
  query?: (req: QueryRequest) => Promise<QueryResponse>
  command?: (req: CommandRequest) => Promise<CommandResponse>
}): HexClient {
  const noopSub = {
    subscriptionId: 'sub-mock',
    topic: { kind: 'active_runs' as const },
    getCurrentSubscriptionId: () => 'sub-mock',
    getLastSeq: () => 0,
    unsubscribe: vi.fn(async () => {}),
  }
  return {
    mode: 'tauri',
    dispose: vi.fn(async () => {}),
    getDaemonInstanceEpoch: () => 1,
    setResyncHandler: vi.fn(),
    setHostErrorHandler: vi.fn(),
    setHostCommandAckHandler: vi.fn(),
    setWorkspaceBoundHandler: vi.fn(),
    query: vi.fn(async (req: QueryRequest): Promise<QueryResponse> => {
      if (handlers.query) return handlers.query(req)
      if (req.op === 'get_session_draft') return { op: 'session_draft', draft: null }
      if (req.op === 'load_session') {
        return { op: 'session_loaded', snapshot: makeSnapshot(req.session_id) }
      }
      if (req.op === 'list_active_runs') {
        return { op: 'active_run_list', runs: [], snapshot_at_ms: Date.now() }
      }
      throw new ProtocolErrorException({
        code: 'unsupported',
        message: `Unsupported query ${req.op}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }),
    command: vi.fn(async (req: CommandRequest): Promise<CommandResponse> => {
      if (handlers.command) return handlers.command(req)
      if (req.op === 'save_session_draft') {
        return makeDraftSavedAck(req.session_id, 1, Date.now())
      }
      if (req.op === 'send_message') {
        return makeMessageAcceptedAck(req.session_id, 2)
      }
      throw new ProtocolErrorException({
        code: 'unsupported',
        message: `Unsupported command ${req.op}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }),
    subscribe: vi.fn(async (topic) => ({ ...noopSub, topic })),
    unsubscribe: vi.fn(async () => {}),
    pickAndBindWorkspace: vi.fn(async () => ({ status: 'cancelled' as const })),
  }
}

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
  vi.restoreAllMocks()
  await act(async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
    useAppStore.setState({
      toasts: [],
      artifacts: [],
      activeArtifactId: null,
      workspaceSets: [],
      boundWorkspaces: [],
      customAvatars: {},
      avatarBlobUrlsByHash: {},
      unifiedThreadsOpen: false,
      unifiedThreads: [],
      unifiedThreadsLoadedFilterKey: null,
      unifiedThreadsFilter: { statusFacet: null, workspaceScopeId: null, backendId: null },
    })
  })
})

describe('INV-V45-06 & INV-V45-07: Queue self-lock, multi-turn liveTurnsBySession, ActiveRuns & Resync', () => {
  it('appends #2 FIFO and immediately sends #1 with retire_queued_item_id when session is idle (0 self-lock)', async () => {
    const sid = 'sess-v45-idle-queue'
    const sentCommands: Array<Record<string, unknown>> = []
    const client = createLiveMockClient({
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'send_message') {
          sentCommands.push(req as unknown as Record<string, unknown>)
          return makeMessageAcceptedAck(sid, 10)
        }
        return makeDraftSavedAck(sid, 2, 100)
      },
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'load_session') {
          return { op: 'session_loaded', snapshot: makeSnapshot(sid, { head_seq: 10 }) }
        }
        return { op: 'session_draft', draft: null }
      },
    })

    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      sessions: [makeSessionSummary(sid, { is_running: false })],
      snapshots: { [sid]: makeSnapshot(sid, { head_seq: 1 }) },
      queuedMessagesBySession: {
        [sid]: [{ id: 'q-1', sessionId: sid, text: 'First queued prompt', mentions: [], createdAtMs: 1 }],
      },
      queuePausedReasonBySession: { [sid]: 'restored_after_restart' },
      draftsBySession: { [sid]: 'Second prompt on Enter' },
    })

    const outcome = await useAppStore.getState().submitComposerMessage(sid)
    expect(outcome).toBe('queued')
    expect(sentCommands).toHaveLength(1)
    expect(sentCommands[0].text).toBe('First queued prompt')
    expect(sentCommands[0].retire_queued_item_id).toBe('q-1')
    expect(useAppStore.getState().queuePausedReasonBySession[sid]).toBeNull()
    expect(useAppStore.getState().queuedMessagesBySession[sid]?.map((m) => m.text)).toEqual([
      'Second prompt on Enter',
    ])
  })

  it('tracks concurrent group turns in liveTurnsBySession and pauses queue when a sibling turn fails', async () => {
    const sid = 'sess-v45-group-wave'
    const sentTexts: string[] = []
    const client = createLiveMockClient({
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'send_message') {
          sentTexts.push(req.text)
          return makeMessageAcceptedAck(sid, 20)
        }
        return makeDraftSavedAck(sid, 1, 100)
      },
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'load_session') {
          return {
            op: 'session_loaded',
            snapshot: makeSnapshot(sid, {
              head_seq: 5,
              summary: makeSessionSummary(sid, { is_running: false }),
              active_turns: [],
            }),
          }
        }
        return { op: 'session_draft', draft: null }
      },
    })

    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      sessions: [makeSessionSummary(sid, { is_running: true })],
      snapshots: { [sid]: makeSnapshot(sid, { head_seq: 1 }) },
      queuedMessagesBySession: {
        [sid]: [{ id: 'q-next', sessionId: sid, text: 'Follow up after wave', mentions: [], createdAtMs: 2 }],
      },
    })

    const store = useAppStore.getState()
    store.applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: 'turn-A',
      bot_id: 'bot-a',
      attempt_epoch: 1,
      seq: 1,
      backend_id: 'codex-cli',
      model_id: 'gpt-5',
      timestamp_ms: 10,
    })
    store.applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: 'turn-B',
      bot_id: 'bot-b',
      attempt_epoch: 1,
      seq: 1,
      backend_id: 'claude-code',
      model_id: 'sonnet',
      timestamp_ms: 11,
    })

    expect(Object.keys(useAppStore.getState().liveTurnsBySession[sid] ?? {}).sort()).toEqual([
      'turn-A',
      'turn-B',
    ])

    // Turn A completes while Turn B is still running -> Turn B stays active, 0 premature drain.
    store.applyStreamDelta({
      kind: 'turn_completed',
      session_id: sid,
      turn_id: 'turn-A',
      bot_id: 'bot-a',
      attempt_epoch: 1,
      seq: 2,
      committed_seq: 3,
      active_generation_ms: 100,
      output_tokens: 12,
      live_tok_per_sec: null,
    })
    await flushMicrotasks()
    expect(Object.keys(useAppStore.getState().liveTurnsBySession[sid] ?? {})).toEqual(['turn-B'])
    expect(useAppStore.getState().liveTurns[sid]?.turn_id).toBe('turn-B')
    expect(sentTexts).toHaveLength(0)

    // Turn B fails -> wave empties cleanly and sets `previous_turn_failed`, 0 auto-drain.
    store.applyStreamDelta({
      kind: 'turn_failed',
      session_id: sid,
      turn_id: 'turn-B',
      bot_id: 'bot-b',
      attempt_epoch: 1,
      seq: 2,
      failure: 'chain_exhausted',
      error: {
        code: 'backend_unavailable',
        message: 'Upstream failed',
        retryable: true,
        recovery_action: { kind: 'retry' },
      },
      per_slot_reasons: [],
    })
    await flushMicrotasks()
    expect(useAppStore.getState().liveTurnsBySession[sid]).toBeUndefined()
    expect(useAppStore.getState().liveTurns[sid]).toBeUndefined()
    expect(useAppStore.getState().queuePausedReasonBySession[sid]).toBe('previous_turn_failed')
    expect(sentTexts).toHaveLength(0)
  })

  it('auto-drains background session queue on ActiveRuns completion and ignores stale replayed turn_completed', async () => {
    const bgSid = 'sess-v45-bg'
    const fgSid = 'sess-v45-fg'
    const sentCommands: Array<{ session_id: string; text: string }> = []
    let loadCount = 0

    const client = createLiveMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'load_session') {
          loadCount += 1
          return {
            op: 'session_loaded',
            snapshot: makeSnapshot(req.session_id, {
              head_seq: 50,
              summary: makeSessionSummary(req.session_id, { is_running: false }),
              active_turns: [],
            }),
          }
        }
        return { op: 'session_draft', draft: null }
      },
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'send_message') {
          sentCommands.push({ session_id: req.session_id, text: req.text })
          return makeMessageAcceptedAck(req.session_id, 51)
        }
        return makeDraftSavedAck(bgSid, 1, 100)
      },
    })

    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      activeSessionId: fgSid,
      sessions: [
        makeSessionSummary(fgSid, { is_running: false }),
        makeSessionSummary(bgSid, { is_running: true }),
      ],
      snapshots: {
        [fgSid]: makeSnapshot(fgSid, { head_seq: 50 }),
        [bgSid]: makeSnapshot(bgSid, {
          head_seq: 49,
          summary: makeSessionSummary(bgSid, { is_running: true }),
        }),
      },
      queuedMessagesBySession: {
        [bgSid]: [{ id: 'q-bg-1', sessionId: bgSid, text: 'Background queued item', mentions: [], createdAtMs: 5 }],
      },
    })

    // First active_runs shows bgSid running; next active_runs shows empty -> triggers background auto-drain.
    useAppStore.getState().applyActiveRunsChanged(
      [
        {
          session_id: bgSid,
          session_title: 'BG',
          turn_id: 'turn-bg',
          bot_id: 'bot-real',
          started_at_ms: 100,
          updated_at_ms: 100,
          current_tool_name: null,
          phase: 'streaming',
        },
      ],
      1_000,
    )
    useAppStore.getState().applyActiveRunsChanged([], 2_000)
    await flushMicrotasks()

    expect(sentCommands).toEqual([{ session_id: bgSid, text: 'Background queued item' }])
    expect(loadCount).toBeGreaterThanOrEqual(1)

    // Stale replayed turn_completed with committed_seq <= initialSnapshotHeadSeq is ignored.
    useAppStore.getState().recordInitialSnapshotHeadSeq(fgSid, 50)
    expect(useAppStore.getState().isStaleReplayedTurnCompleted(fgSid, 'old-turn', 40)).toBe(true)
    expect(useAppStore.getState().isStaleReplayedTurnCompleted(fgSid, 'new-turn', 51)).toBe(false)

    // Pure helper guard sanity
    expect(
      canAutoDrainAfterSnapshot({
        snapshot: makeSnapshot(fgSid, { head_seq: 50 }),
        queuedCount: 1,
        pausedReason: 'restored_after_restart',
        hasLiveTurns: false,
        dispatchInFlight: false,
      }),
    ).toBe(false)
  })
})

describe('INV-V45-08: SQLite draft queue persistence, 0ms flush, 48 KiB budget & warm-restart safety', () => {
  it('flushes queued_messages immediately via SaveSessionDraft (0 localStorage), enforces 48 KiB budget, flushes on hex://flush-drafts, and restores paused', async () => {
    const sid = 'sess-v45-draft-queue'
    const saveDraftCalls: Array<Record<string, unknown>> = []
    const sentCommands: Array<Record<string, unknown>> = []

    const client = createLiveMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_session_draft') {
          return {
            op: 'session_draft',
            draft: {
              session_id: sid,
              text: '',
              stashed_text: null,
              attachments: [],
              updated_at_ms: 100,
              revision: 4,
              writer_window_id: 'other-window',
              queued_messages: [
                { id: 'q-warm-1', text: 'Restored item 1', mentions: [], created_at_ms: 90 },
                { id: 'q-warm-2', text: 'Restored item 2', mentions: [], created_at_ms: 95 },
              ],
            } as unknown as Extract<QueryResponse, { op: 'session_draft' }>['draft'],
          }
        }
        return { op: 'session_loaded', snapshot: makeSnapshot(sid, { head_seq: 1 }) }
      },
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'save_session_draft') {
          saveDraftCalls.push(req as unknown as Record<string, unknown>)
          return makeDraftSavedAck(sid, 5, 200)
        }
        if (req.op === 'send_message') {
          sentCommands.push(req as unknown as Record<string, unknown>)
          return makeMessageAcceptedAck(sid, 2)
        }
        return makeDraftSavedAck(sid, 5, 200)
      },
    })

    const storageSetSpy = vi.spyOn(Storage.prototype, 'setItem')
    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      sessions: [makeSessionSummary(sid)],
      snapshots: { [sid]: makeSnapshot(sid) },
    })

    // 1. Enqueue triggers immediate (0ms) SaveSessionDraft with queued_messages and 0 localStorage writes.
    useAppStore.getState().enqueueComposerMessage(sid, 'Persist me immediately')
    await flushMicrotasks()
    expect(saveDraftCalls.length).toBeGreaterThanOrEqual(1)
    const lastSave = saveDraftCalls[saveDraftCalls.length - 1]
    expect(Array.isArray(lastSave.queued_messages)).toBe(true)
    expect((lastSave.queued_messages as Array<{ text: string }>)[0]?.text).toBe(
      'Persist me immediately',
    )
    expect(
      storageSetSpy.mock.calls.some(([k]) => String(k).toLowerCase().includes('queue')),
    ).toBe(false)

    // 2. 48 KiB combined budget check (text + stashed + queued)
    const warn = validateDraftForSave('a'.repeat(20_000), 'b'.repeat(20_000), [], [], [
      { id: 'q-big', text: 'c'.repeat(10_000), mentions: [], created_at_ms: 1 },
    ])
    expect(warn?.code).toBe('combined_too_large')

    // 3. hex://flush-drafts triggers flushAllPendingDraftSaves
    saveDraftCalls.length = 0
    useAppStore.getState().setSessionDraft(sid, 'Draft before quit')
    window.dispatchEvent(new Event('hex://flush-drafts'))
    await flushMicrotasks()
    expect(saveDraftCalls.some((c) => c.text === 'Draft before quit')).toBe(true)

    // 4. Warm-restart hydration sets restored_after_restart with 0 automatic SendMessage calls.
    useAppStore.getState().resetComposerQueueTransient()
    useAppStore.setState({
      queuedMessagesBySession: {},
      draftsBySession: {},
      activeSessionId: sid,
    })
    await useAppStore.getState().hydrateSessionDraft(sid)
    expect(sentCommands).toHaveLength(0)
    expect(useAppStore.getState().queuePausedReasonBySession[sid]).toBe('restored_after_restart')
    expect(useAppStore.getState().queuedMessagesBySession[sid]?.map((m) => m.id)).toEqual([
      'q-warm-1',
      'q-warm-2',
    ])

    // 5. ComposerQueueBar shows restored badge & one-click Continue button sending FIFO #1
    await i18n.changeLanguage('zh-CN')
    const el = await mountNode(
      <ComposerQueueBar
        items={useAppStore.getState().queuedMessagesBySession[sid] ?? []}
        isStreaming={false}
        steerCapability="unsupported"
        steerInFlight={false}
        lastSteerOutcome={null}
        hasDraft={false}
        hasStashedDraft={false}
        onEdit={vi.fn()}
        onRemove={vi.fn()}
        onLiveSteer={vi.fn()}
        onInterruptAndRequeue={vi.fn()}
        onInterrupt={vi.fn()}
        onDismissSteerOutcome={vi.fn()}
        onToggleStash={vi.fn()}
      />,
    )
    const badge = el.querySelector('[data-queue-paused-badge="restored_after_restart"]')
    expect(badge?.textContent).toContain('已恢复')
    const continueBtn = el.querySelector<HTMLButtonElement>('[data-queue-continue-btn]')!
    expect(continueBtn).not.toBeNull()
    await act(async () => {
      continueBtn.click()
    })
    await flushMicrotasks()
    expect(sentCommands).toHaveLength(1)
    expect(sentCommands[0].text).toBe('Restored item 1')
    expect(sentCommands[0].retire_queued_item_id).toBe('q-warm-1')
  })
})

describe('INV-V45-09 & INV-V45-10: Browser auto-freeze, screencast sync, 3-state lamp & humanized errors', () => {
  it('auto-freezes PNG on annotate, drives set_browser_screencast on exit/hide, never shows green when stopped, and localizes VisualOverlayCanvas Conflict', async () => {
    await i18n.changeLanguage('zh-CN')
    const sid = 'sess-v45-browser'
    const screencastCalls: boolean[] = []
    let captureCount = 0

    const frame = {
      frame_id: { session_id: sid, target_generation: 1, document_epoch: 2, sequence: 5 },
      viewport: { width: 1280, height: 750, dpr_milli: 2000 },
      viewport_box: { x: 0, y: 0, width: 1280, height: 750 },
      origin: 'http://localhost:3000',
      png_byte_len: 0,
      captured_at_ms: 100,
    }

    const client = createLiveMockClient({
      query: async (req) => {
        if (req.op === 'get_browser_frame_summary') {
          return { op: 'browser_frame_summary', session_id: sid, state: 'ready', frame }
        }
        if (req.op === 'get_browser_diagnostics') {
          return {
            op: 'browser_diagnostics',
            diagnostics: {
              session_id: sid,
              console: [],
              network: [],
              console_capacity: 128,
              network_capacity: 128,
            },
          }
        }
        return { op: 'session_draft', draft: null }
      },
      command: async (req): Promise<CommandResponse> => {
        const raw = req as unknown as { op: string; active?: boolean }
        if (raw.op === 'open_browser_session') {
          return {
            op: 'browser_session_opened',
            session_id: sid,
            state: 'ready',
            viewport: { width: 1280, height: 750, dpr_milli: 2000 },
          }
        }
        if (raw.op === 'close_browser_session') {
          return {
            op: 'browser_session_closed',
            session_id: sid,
            state: 'closed',
            cleanup: 'confirmed',
          }
        }
        if (raw.op === 'capture_browser_frame') {
          captureCount += 1
          return { op: 'browser_frame_captured', frame }
        }
        if (raw.op === 'set_browser_screencast') {
          screencastCalls.push(Boolean(raw.active))
          return {
            op: 'browser_screencast_updated',
            session_id: sid,
            active: Boolean(raw.active),
          } as unknown as CommandResponse
        }
        return makeDraftSavedAck(sid, 1, 100)
      },
    })

    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      activeSessionId: sid,
      sidecarOpen: true,
      browserAnnotateMode: false,
    })

    const el = await mountNode(<BrowserCuaSidecar isVisible />)
    await flushMicrotasks()

    // Live streaming -> green dot (`live`) & screencast requested `true`
    expect(screencastCalls).toContain(true)
    expect(el.querySelector('[data-browser-stream-state="live"]')).not.toBeNull()

    // Enter annotation mode -> auto-captures PNG & stops screencast (`false`) & shows frozen blue lamp
    const beforeCap = captureCount
    await act(async () => {
      useAppStore.getState().setBrowserAnnotateMode(true)
    })
    await flushMicrotasks()
    expect(captureCount).toBeGreaterThan(beforeCap)
    expect(screencastCalls[screencastCalls.length - 1]).toBe(false)
    expect(el.querySelector('[data-browser-stream-state="frozen"]')).not.toBeNull()

    // Exit annotation mode -> immediately resumes live screencast (`true`)
    await act(async () => {
      useAppStore.getState().setBrowserAnnotateMode(false)
    })
    await flushMicrotasks()
    expect(screencastCalls[screencastCalls.length - 1]).toBe(true)

    // Stopped screencast while ready -> amber paused lamp + Resume button (NEVER green!)
    await act(async () => {
      useAppStore.setState({ browserScreencastActive: false })
    })
    expect(el.querySelector('[data-browser-stream-state="paused"]')).not.toBeNull()
    expect(el.querySelector('[data-browser-stream-state="live"]')).toBeNull()
    expect(el.querySelector('[data-browser-resume-stream-btn]')).not.toBeNull()

    // Switching visibility off while live-streaming (e.g. IDE tab) stops screencast for 0% background CPU
    await act(async () => {
      useAppStore.setState({ browserScreencastActive: true })
    })
    await act(async () => {
      root!.render(
        <TooltipProvider>
          <BrowserCuaSidecar isVisible={false} />
        </TooltipProvider>,
      )
    })
    await flushMicrotasks()
    expect(screencastCalls[screencastCalls.length - 1]).toBe(false)

    // VisualOverlayCanvas localizes Conflict without bare English "Conflict"
    // Mount VisualOverlayCanvas first so BrowserCuaSidecar unmount cleanup (closeBrowserSession -> resetVisualOverlayState)
    // completes before seeding visualError.
    await act(async () => {
      root!.render(
        <TooltipProvider>
          <VisualOverlayCanvas
            sessionId={sid}
            frameId={frame.frame_id}
            viewportWidth={1280}
            viewportHeight={750}
            hideEmbeddedStage
          />
        </TooltipProvider>,
      )
    })
    await act(async () => {
      useAppStore.setState({
        visualError: {
          code: 'conflict',
          message: 'Conflict',
          retryable: true,
          recovery_action: { kind: 'retry' },
        },
      })
    })
    const errEl = el.querySelector('[data-visual-overlay-error]')!
    expect(errEl.textContent).not.toBe('Conflict')
    expect(errEl.textContent).toContain(i18n.t('errors.conflict'))
    expect(el.querySelector('[data-visual-overlay-error-guidance]')?.textContent).toContain(
      i18n.t('p2b.visualConflictRecoveryHint'),
    )
  })
})

describe('INV-V45-04 & INV-V45-05 + msg_976e4c0b89af: Out-of-workspace file:// guard, pair-only IPC & rejection localization', () => {
  it('blocks out-of-workspace file:// links with 0 IPC read and forwards pair-only { path, sessionId, scopeId } for bound vs unbound previews', async () => {
    await i18n.changeLanguage('zh-CN')
    const sid = 'sess-v45-links'
    const scopeId = 'scope-primary-1'
    const linkedScopeId = 'scope-linked-1'

    const invokeCalls: Array<{ cmd: string; args: Record<string, unknown> }> = []
    const tauriWindow = window as unknown as Record<string, unknown>
    const prevInternals = tauriWindow.__TAURI_INTERNALS__
    tauriWindow.__TAURI_INTERNALS__ = {
      invoke: vi.fn(async (cmd: string, args: Record<string, unknown>) => {
        invokeCalls.push({ cmd, args })
        return {
          file_name: 'notes.md',
          display_path: '/linked-repo/notes.md',
          content_utf8: '# Linked Notes',
          byte_len: 14,
        }
      }),
    }
    try {
      const transport = new TauriTransport()

      // (a) Bound session pair -> forwards { path, sessionId, scopeId } (0 absolute root paths!)
      await transport.readLocalPreviewFile('/linked-repo/notes.md', { sessionId: sid, scopeId })
      expect(invokeCalls[0]).toEqual({
        cmd: 'hex_read_local_preview_file',
        args: { path: '/linked-repo/notes.md', sessionId: sid, scopeId },
      })

      // (b) Unbound or partial pair -> omits BOTH sessionId & scopeId so only { path } is sent!
      await transport.readLocalPreviewFile('/exports/report.md')
      await transport.readLocalPreviewFile('/exports/report.md', { sessionId: sid })
      await transport.readLocalPreviewFile('/exports/report.md', { scopeId })
      expect(invokeCalls[1]).toEqual({
        cmd: 'hex_read_local_preview_file',
        args: { path: '/exports/report.md' },
      })
      expect(invokeCalls[2]).toEqual({
        cmd: 'hex_read_local_preview_file',
        args: { path: '/exports/report.md' },
      })
      expect(invokeCalls[3]).toEqual({
        cmd: 'hex_read_local_preview_file',
        args: { path: '/exports/report.md' },
      })

      // inlineArtifactPool.ts absPath branch: bound passes pair, unbound omits pair
      const readSpy = vi.fn(async () => ({
        file_name: 'chart.svg',
        display_path: '/linked-repo/chart.svg',
        content_utf8: '<svg/>',
        byte_len: 6,
      }))
      const mockClient = {
        ...createLiveMockClient({}),
        readLocalPreviewFile: readSpy,
      }
      await readInlineReceiptContent(mockClient, {
        absPath: '/linked-repo/chart.svg',
        relPath: null,
        sessionId: sid,
        workspaceScopeId: scopeId,
        isStillValid: () => true,
      })
      expect(readSpy).toHaveBeenLastCalledWith('/linked-repo/chart.svg', {
        sessionId: sid,
        scopeId,
      })
      await readInlineReceiptContent(mockClient, {
        absPath: '/exports/chart.svg',
        relPath: null,
        sessionId: sid,
        workspaceScopeId: null,
        isStillValid: () => true,
      })
      expect(readSpy).toHaveBeenLastCalledWith('/exports/chart.svg')

      // (c) MarkdownBody out-of-workspace file:// renders blocked pill with 0 IPC read on click;
      //     linked-root file:// forwards pair-only { sessionId, scopeId }.
      await useAppStore.getState().setClient(mockClient)
      readSpy.mockClear()
      useAppStore.setState({
        workspaceSets: [
          {
            set_id: 'set-1',
            display_name: 'Main Set',
            primary_scope_id: scopeId,
            linked_roots: [
              {
                alias: 'docs',
                workspace_scope_id: linkedScopeId,
                display_name: '/linked-repo',
                read_only: true,
              },
            ],
            updated_at_ms: 100,
          },
        ],
      })

      const el = await mountNode(
        <MarkdownBody
          workspaceRootPath="/workspace/main"
          inlineSessionId={sid}
          inlineWorkspaceScopeId={scopeId}
        >
          {
            'See [plan](file:///Users/demo/.gemini/antigravity/implementation_plan.md) and [linked](file:///linked-repo/notes.md)'
          }
        </MarkdownBody>,
      )

      const blockedPill = el.querySelector<HTMLButtonElement>(
        '[data-out-of-workspace-link="/Users/demo/.gemini/antigravity/implementation_plan.md"]',
      )!
      expect(blockedPill).not.toBeNull()
      expect(blockedPill.textContent).toContain('工作区外路径')
      await act(async () => {
        blockedPill.click()
      })
      await flushMicrotasks()
      expect(readSpy).not.toHaveBeenCalled()
      expect(
        useAppStore
          .getState()
          .toasts.some((t) => t.action?.label === i18n.t('chat.localPreviewCopyPath')),
      ).toBe(true)

      // Linked root link forwards strict { sessionId, scopeId } pair
      const linkedAnchor = el.querySelector<HTMLAnchorElement>('a')!
      await act(async () => {
        linkedAnchor.click()
      })
      await flushMicrotasks()
      expect(readSpy).toHaveBeenCalledWith('/linked-repo/notes.md', {
        sessionId: sid,
        scopeId,
      })
    } finally {
      if (prevInternals === undefined) delete tauriWindow.__TAURI_INTERNALS__
      else tauriWindow.__TAURI_INTERNALS__ = prevInternals
    }
  })

  it('keeps Requested action was rejected strictly for user decline and localizes system denials accurately', async () => {
    await i18n.changeLanguage('zh-CN')
    expect(localizeAssistantRejectionText('Requested action was rejected.')).toBe(
      i18n.t('chat.rejectedActionSettled'),
    )

    const ro = parseStructuredChatError({ message: 'read_only_plan_denied: cannot write' })
    expect(ro.rawCode).toBe('policy_hard_refusal')
    expect(ro.title).toBe(i18n.t('errors.readOnlyPlanDeniedTitle'))
    expect(ro.title).not.toBe(i18n.t('errors.actionRejectedTitle'))

    const prot = parseStructuredChatError({
      code: 'policy_hard_refusal',
      message: 'protected_path_denied: .hexagon/hooks.json',
    })
    expect(prot.rawCode).toBe('policy_hard_refusal')
    expect(prot.title).toContain('.hexagon/hooks.json')
    expect(prot.title).not.toBe(i18n.t('errors.actionRejectedTitle'))

    const schema = parseStructuredChatError({
      message: 'schema_rejected: run_command',
    })
    expect(schema.rawCode).toBe('validation_failed')
    expect(schema.title).toContain('run_command')

    expect(
      formatProtocolErrorMessage({
        code: 'policy_hard_refusal',
        message: 'policy_denied: read-only linked repo',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    ).toBe(i18n.t('errors.policyDeniedTitle'))
  })
})

describe('INV-V45-11 & INV-V45-12: Emoji avatar persistence & UnifiedThreadsView keyboard isolation', () => {
  it('resolves saved Emoji avatar across views without dataUrl and syncs AvatarSetupDialog across avatarHash', async () => {
    useAppStore.getState().setCustomAvatar('bot:bot-emoji', { emoji: '🧩', shape: 'circle' })
    const resolved = resolveEntityAvatarMeta(
      useAppStore.getState().customAvatars,
      {},
      'bot',
      'bot-emoji',
      null,
    )
    expect(resolved).toEqual({ emoji: '🧩', shape: 'circle' })

    const onSave = vi.fn()
    await mountNode(
      <AvatarSetupDialog
        open
        onOpenChange={vi.fn()}
        mode="bot"
        entityId="bot-emoji"
        entityName="木匠领班"
        currentAvatar={resolved}
        avatarHash={null}
        onSave={onSave}
      />,
    )
    expect(document.body.textContent).toContain('🧩')
  })

  it('isolates UnifiedThreadsView Select keyboard navigation from Enter jump and supersedes stale filter refreshes', async () => {
    const selectSessionSpy = vi.fn(async () => {})
    let resolveFirst!: (rows: UnifiedThreadRow[]) => void
    let resolveSecond!: (rows: UnifiedThreadRow[]) => void
    let queryCount = 0

    const makeRow = (id: string, title: string): UnifiedThreadRow => ({
      session_id: id,
      title,
      status_facet: 'idle',
      workspace_scope_id: 'ws-a',
      workspace_label: 'joinery-studio',
      backend_id: 'codex-cli',
      worktree_branch: null,
      active_epoch_no: 1,
      has_needs_you: false,
      has_verify_alert: false,
      updated_at_ms: 100,
    })

    const client = createLiveMockClient({
      query: async (req) => {
        if (req.op === 'list_unified_threads') {
          queryCount += 1
          const callNo = queryCount
          const rows = await new Promise<UnifiedThreadRow[]>((r) => {
            if (callNo === 1) resolveFirst = r
            else resolveSecond = r
          })
          return { op: 'unified_thread_list', rows, next_cursor: null, has_more: false }
        }
        return { op: 'session_draft', draft: null }
      },
    })

    const origSelectSession = useAppStore.getState().selectSession
    await useAppStore.getState().setClient(client)
    try {
      useAppStore.setState({
        unifiedThreadsOpen: true,
        unifiedThreads: [makeRow('sess-old', 'Old Joinery Thread')],
        unifiedThreadsLoadedFilterKey: 'all|all|all',
        boundWorkspaces: [
          { kind: 'git_repo', scope_id: 'ws-a', common_dir_hash: 'a'.repeat(64), display_name: '/ws/joinery-studio', branch: 'main', dirty_count: 0 },
          { kind: 'git_repo', scope_id: 'ws-b', common_dir_hash: 'b'.repeat(64), display_name: '/ws/new-repo', branch: 'main', dirty_count: 0 },
        ],
        selectSession: selectSessionSpy,
      })

    await mountNode(<UnifiedThreadsView />)
    const trigger = document.body.querySelector<HTMLButtonElement>('[data-threads-workspace-filter]')!
    expect(trigger).not.toBeNull()

    // Pressing ArrowUp + Enter on Select trigger MUST NOT jump to sess-old
    await act(async () => {
      trigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true }))
      trigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    expect(selectSessionSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().unifiedThreadsOpen).toBe(true)

    // Fast filter change while first query is still in flight supersedes stale request (never dropped by busyKeys!)
    await act(async () => {
      useAppStore.getState().setUnifiedThreadsFilter({ workspaceScopeId: 'ws-b' })
    })
    await flushMicrotasks()
    expect(queryCount).toBe(2)

    // Resolve second (newer) before first (stale); stale result is dropped!
    await act(async () => {
      resolveSecond([makeRow('sess-new', 'New Repo Thread')])
    })
    await flushMicrotasks()
    await act(async () => {
      resolveFirst([makeRow('sess-stale', 'Stale Joinery Thread')])
    })
    await flushMicrotasks()
    expect(useAppStore.getState().unifiedThreads.map((r) => r.session_id)).toEqual(['sess-new'])
    } finally {
      await act(async () => {
        useAppStore.setState({ selectSession: origSelectSession })
      })
    }
  })
})

describe('INV-V45-14: Chinese hiring phrases, Offline demo deprioritization & 7-locale hygiene', () => {
  it('detects natural Chinese hiring phrases without false-triggering ordinary code search', () => {
    const userMsg = (text: string): TimelineEntry => ({
      seq: 1,
      session_id: 's1',
      timestamp_ms: 1,
      kind: { kind: 'user_message', text, attachments: [], mentions: [] },
    })

    const foreman = detectPassiveHiringSuggestion([userMsg('请找个木工设计领班帮我把关')])
    expect(foreman).not.toBeNull()
    expect(foreman?.customTitle).toContain('木工设计领班')

    const sec = detectPassiveHiringSuggestion([userMsg('想找个安全评审专家来查权限')])
    expect(sec?.roleTitleKey).toBe('hiring.suggestRustTitle')

    const codeSearch = detectPassiveHiringSuggestion([userMsg('帮我找一个解析 JSON 的函数')])
    expect(codeSearch).toBeNull()
  })

  it('prefers non-Offline-demo ready real bot and normalizes legacy Offline demo label on real engines', () => {
    const backends: AgentBackendStatus[] = [
      {
        backend_id: 'codex-cli',
        host_id: { kind: 'local_host' },
        display_name: 'Codex CLI',
        kind: 'cli',
        capabilities: {
          streaming: true,
          native_tools: true,
          mcp_injection: true,
          session_resume: true,
          multimodal_vision: false,
          exact_usage_tokens: true,
          quota_probe: false,
          cua_compatible: false,
          cancel_inflight: true,
        },
        orthogonal: {
          installation: { kind: 'available', resolved_path: '/usr/local/bin/codex', version: '0.180.0' },
          auth: 'authenticated',
          protocol: { kind: 'cli' },
          driver_version: '0.180.0',
          privilege_boundary: 'local_user_privilege',
          inspected_at_ms: 100,
        },
        ui_status: { primary: 'ready', sub_badges: [] },
        available_models: ['gpt-5'],
        execution_readiness: { kind: 'ready' },
      },
    ]
    const chains: FallbackChain[] = [
      {
        chain_id: 'chain-1',
        name: 'Real Chain',
        shared: true,
        slots: [{ backend_id: 'codex-cli', model_id: 'gpt-5', effort: null, health: { kind: 'ready' } }],
        updated_at_ms: 100,
      },
    ]
    const legacyBot = {
      bot_id: 'bot-legacy',
      display_name: 'Offline demo',
      fallback_chain_id: 'chain-1',
    } as Bot
    const realBot = {
      bot_id: 'bot-real',
      display_name: 'Architect',
      fallback_chain_id: 'chain-1',
    } as Bot

    expect(pickPreferredDefaultBot([legacyBot, realBot], chains, backends)?.bot_id).toBe('bot-real')
    expect(formatBotDisplayNameForUi(legacyBot, chains, backends, 'Hexagon')).toBe('Hexagon')
  })

  it('maintains 100% 7-locale parity, 0 FORBIDDEN_RE hits on V45 copy, and 0 CJK leaks in Latin locales', () => {
    const locales: Record<string, Record<string, unknown>> = {
      en: enLocale,
      es: esLocale,
      fr: frLocale,
      ja: jaLocale,
      pt: ptLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
    }
    const FORBIDDEN_RE = /\b(?:ACP|proxy|relay|token\s+extract)\b|代理|中继|中转/i
    const CJK_RE = /[\u3040-\u30ff\u3400-\u9fff\uf900-\ufaff]/

    const v45Keys = [
      'composerQueue.restoredPausedBadge',
      'composerQueue.failedPausedBadge',
      'composerQueue.pausedBadge',
      'composerQueue.continueSending',
      'browser.streamFrozenAnnotating',
      'browser.streamPaused',
      'browser.resumeStreamAction',
      'p2b.visualConflictRecoveryHint',
      'p2b.errors.maxElementsSelected',
      'p2b.errors.invalidCssMutationCount',
      'p2b.errors.unsafeCssEditRejected',
      'p2b.errors.humanConfirmRequired',
      'p2b.errors.noActiveEpoch',
      'p2b.errors.waitingForScreenshotDigest',
      'p2b.errors.selectOrDrawRequired',
      'chat.outsideWorkspacePathBadge',
      'errors.readOnlyPlanDeniedTitle',
      'errors.readOnlyPlanDeniedHint',
      'errors.protectedPathDeniedTitle',
      'errors.protectedPathDeniedGenericTitle',
      'errors.protectedPathDeniedHint',
      'errors.policyDeniedTitle',
      'errors.policyDeniedHint',
      'errors.schemaRejectedTitle',
      'errors.schemaRejectedGenericTitle',
      'errors.schemaRejectedHint',
      'tier0Manifest.presetDirectoryTitle',
      'tier0Manifest.presetDirectorySubtitle',
      'tier0Manifest.presetGroupAll',
      'tier0Manifest.presetGroupCore',
      'tier0Manifest.presetGroupEcosystem',
      'tier0Manifest.presetSearchPlaceholder',
      'tier0Manifest.presetNoMatches',
      'tier0Manifest.presetBuiltInBadge',
      'tier0Manifest.presetEcosystemBadge',
      'tier0Manifest.presetConfiguredBadge',
    ]

    const getKey = (obj: Record<string, unknown>, dotted: string): string => {
      let cur: unknown = obj
      for (const seg of dotted.split('.')) {
        cur = (cur as Record<string, unknown>)?.[seg]
      }
      return typeof cur === 'string' ? cur : ''
    }

    for (const [lang, obj] of Object.entries(locales)) {
      for (const key of v45Keys) {
        const val = getKey(obj, key)
        expect(val.length, `${lang}.${key} missing`).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(val), `${lang}.${key} hit FORBIDDEN_RE: ${val}`).toBe(false)
        if (lang === 'en' || lang === 'es' || lang === 'fr' || lang === 'pt') {
          expect(CJK_RE.test(val), `${lang}.${key} has CJK leak: ${val}`).toBe(false)
        }
      }
    }
  })
})

describe('INV-V46-Q-01..06: Queue lifecycle & wire_log replay protection', () => {
  it('INV-V46-Q-01: selectSession clears prev liveTurns* without mutating sessions[prev].is_running so ActiveRuns auto-drains background queue', async () => {
    const sidA = 'sess-v46-q01-a'
    const sidB = 'sess-v46-q01-b'
    const sent: Array<{ session_id: string; text: string }> = []
    const client = createLiveMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'load_session') {
          return {
            op: 'session_loaded',
            snapshot: makeSnapshot(req.session_id, {
              head_seq: 12,
              summary: makeSessionSummary(req.session_id, { is_running: false }),
              active_turns: [],
            }),
          }
        }
        return { op: 'session_draft', draft: null }
      },
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'send_message') {
          sent.push({ session_id: req.session_id, text: req.text })
          return makeMessageAcceptedAck(req.session_id, 13)
        }
        return makeDraftSavedAck(sidA, 1, 100)
      },
    })

    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      activeSessionId: sidA,
      sessions: [
        makeSessionSummary(sidA, { is_running: true }),
        makeSessionSummary(sidB, { is_running: false }),
      ],
      snapshots: {
        [sidA]: makeSnapshot(sidA, {
          head_seq: 10,
          summary: makeSessionSummary(sidA, { is_running: true }),
        }),
        [sidB]: makeSnapshot(sidB, { head_seq: 1 }),
      },
      queuedMessagesBySession: {
        [sidA]: [{ id: 'q-bg-auto', sessionId: sidA, text: 'Background auto-drain item', mentions: [], createdAtMs: 1 }],
      },
    })

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sidA,
      turn_id: 'turn-q01',
      bot_id: 'bot-real',
      attempt_epoch: 1,
      seq: 1,
      backend_id: 'codex-cli',
      model_id: 'gpt-5',
      timestamp_ms: 1_700_000_000_500,
    })
    expect(useAppStore.getState().liveTurns[sidA]?.turn_id).toBe('turn-q01')

    // Switch away to sidB (Cmd+N / session switch): clears liveTurns*[sidA], preserves sessions[sidA].is_running === true
    await useAppStore.getState().selectSession(sidB)
    expect(useAppStore.getState().liveTurns[sidA]).toBeUndefined()
    expect(useAppStore.getState().liveTurnsBySession[sidA]).toBeUndefined()
    expect(useAppStore.getState().sessions.find((s) => s.session_id === sidA)?.is_running).toBe(true)

    // Authoritative ActiveRuns transitions from [sidA] -> [] -> background sidA drains immediately!
    useAppStore.getState().applyActiveRunsChanged(
      [
        {
          session_id: sidA,
          session_title: 'A',
          turn_id: 'turn-q01',
          bot_id: 'bot-real',
          started_at_ms: 100,
          updated_at_ms: 100,
          current_tool_name: null,
          phase: 'streaming',
        },
      ],
      5_000,
    )
    useAppStore.getState().applyActiveRunsChanged([], 6_000)
    await flushMicrotasks()

    expect(sent).toEqual([{ session_id: sidA, text: 'Background auto-drain item' }])
  })

  it('INV-V46-Q-02 & INV-V46-Q-03: historical wire_log replay is rejected and warm-restart restored_after_restart is preserved across TurnCancelled/TurnFailed replay', async () => {
    const sid = 'sess-v46-q02-warm'
    const baseSnap = makeSnapshot(sid, {
      head_seq: 25,
      summary: makeSessionSummary(sid, { is_running: false, updated_at_ms: 1_700_000_010_000 }),
      entries: [
        {
          session_id: sid,
          seq: 24,
          timestamp_ms: 1_700_000_009_000,
          kind: {
            kind: 'assistant_message',
            bot_id: 'bot-real',
            turn_id: 'turn-old-committed',
            attempt_epoch: 1,
            backend_id: 'codex-cli',
            model_id: 'gpt-5',
            text: 'Prior reply',
            tool_receipts: [],
          },
        },
      ],
    })
    const client = createLiveMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'load_session') return { op: 'session_loaded', snapshot: baseSnap }
        return { op: 'session_draft', draft: null }
      },
    })
    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      sessions: [baseSnap.summary],
      snapshots: { [sid]: baseSnap },
      queuedMessagesBySession: {
        [sid]: [{ id: 'q-warm-1', sessionId: sid, text: 'Restored prompt', mentions: [], createdAtMs: 1 }],
      },
      queuePausedReasonBySession: { [sid]: 'restored_after_restart' },
    })
    useAppStore.getState().reconcileSessionQueueAfterSnapshot(sid, baseSnap, { recordInitialHeadSeq: true })

    // 1. Replayed historical turn_started (committed turn or timestamp <= updated_at_ms on idle baseline) is dropped
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: 'turn-old-committed',
      bot_id: 'bot-real',
      attempt_epoch: 1,
      seq: 1,
      backend_id: 'codex-cli',
      model_id: 'gpt-5',
      timestamp_ms: 1_700_000_008_000,
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: 'turn-old-cancelled',
      bot_id: 'bot-real',
      attempt_epoch: 1,
      seq: 2,
      backend_id: 'codex-cli',
      model_id: 'gpt-5',
      timestamp_ms: 1_700_000_009_500,
    })
    expect(useAppStore.getState().liveTurns[sid]).toBeUndefined()
    expect(useAppStore.getState().liveTurnsBySession[sid]).toBeUndefined()

    // 2. Replayed turn_completed checks baseline first -> returns true (stale!)
    expect(useAppStore.getState().isStaleReplayedTurnCompleted(sid, 'turn-old-committed', 24)).toBe(true)

    // 3. Replayed turn_cancelled and inactive turn_failed NEVER overwrite 'restored_after_restart'
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_cancelled',
      session_id: sid,
      turn_id: 'turn-old-cancelled',
      bot_id: 'bot-real',
      attempt_epoch: 1,
      seq: 3,
      cleanup: 'confirmed',
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_failed',
      session_id: sid,
      turn_id: 'turn-old-failed',
      bot_id: 'bot-real',
      attempt_epoch: 1,
      seq: 4,
      failure: 'chain_exhausted',
      error: {
        code: 'backend_unavailable',
        message: 'Old error',
        retryable: true,
        recovery_action: { kind: 'retry' },
      },
      per_slot_reasons: [],
    })
    expect(useAppStore.getState().queuePausedReasonBySession[sid]).toBe('restored_after_restart')
  })

  it('INV-V46-Q-04: TauriTransport preserves sibling session_timeline lastSeq on resync_required, draftPersistence skips self retire_draft echo, and fast reply during relayNextQueuedMessage drains #2', async () => {
    // Part A: TauriTransport preserves sibling lastSeq on same-epoch resync_required
    let frameHandler: ((ev: { payload: unknown }) => void) | null = null
    const subCalls: Array<Record<string, unknown>> = []
    const transport = new TauriTransport({
      listen: async (event, cb) => {
        if (event === 'hex://server-frame') frameHandler = cb as (ev: { payload: unknown }) => void
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_stream_subscribe') {
          subCalls.push(args ?? {})
          return (args?.subscriptionId as string) as T
        }
        return undefined as T
      },
    })
    transport.setResyncHandler(async () => {})
    const runsSub = await transport.subscribe(
      { kind: 'active_runs' },
      { onEvent: () => {} },
      { subscriptionId: 'sub_runs_1', sinceSeq: 5 },
    )
    const timelineSub = await transport.subscribe(
      { kind: 'session_timeline', session_id: 'sess-sibling' },
      { onEvent: () => {} },
      { subscriptionId: 'sub_timeline_1', sinceSeq: 42 },
    )
    frameHandler!({
      payload: {
        type: 'resync_required',
        subscription_id: 'sub_runs_1',
        reason: 'ring_buffer_lagged',
        current_head_seq: 18,
      },
    })
    await transport.waitForIdle()
    // V418 (§3): Scoped ResyncRequired isolates sibling session_timeline completely (0 teardown/resubscribe, lastSeq preserved)
    const timelineResub = subCalls.filter(
      (c) => (c.topic as { kind?: string } | undefined)?.kind === 'session_timeline',
    )
    const runsResub = subCalls.filter(
      (c) => (c.topic as { kind?: string } | undefined)?.kind === 'active_runs',
    )
    expect(timelineResub).toHaveLength(1)
    expect(timelineSub.getCurrentSubscriptionId()).toBe('sub_timeline_1')
    expect(timelineSub.getLastSeq()).toBe(42)
    expect(runsResub).toHaveLength(2)
    expect(runsResub[1].sinceSeq).toBe(18)
    expect(runsSub.getCurrentSubscriptionId()).not.toBe('sub_runs_1')
    await transport.dispose()

    // Part B: Fast reply completing WHILE relayNextQueuedMessage awaits load_session still drains #2,
    // and self-emitted retire_draft echo at currentRev with !writer_window_id && !cleared does NOT re-hydrate.
    const sid = 'sess-v46-q04-fast'
    const sentTexts: string[] = []
    let draftQueryCount = 0
    let resolveFirstLoad!: (snap: CanonicalSessionSnapshot) => void
    let loadCallIdx = 0
    const client = createLiveMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_session_draft') {
          draftQueryCount += 1
          return { op: 'session_draft', draft: null }
        }
        if (req.op === 'load_session') {
          loadCallIdx += 1
          if (loadCallIdx === 1) {
            const snap = await new Promise<CanonicalSessionSnapshot>((resolve) => {
              resolveFirstLoad = resolve
            })
            return { op: 'session_loaded', snapshot: snap }
          }
          return {
            op: 'session_loaded',
            snapshot: makeSnapshot(sid, {
              head_seq: 20 + loadCallIdx,
              summary: makeSessionSummary(sid, { is_running: false }),
              active_turns: [],
            }),
          }
        }
        return { op: 'session_draft', draft: null }
      },
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'send_message') {
          sentTexts.push(req.text)
          const seq = 20 + sentTexts.length
          return makeMessageAcceptedAck(sid, seq)
        }
        return makeDraftSavedAck(sid, 5, 100)
      },
    })

    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      sessions: [makeSessionSummary(sid, { is_running: false })],
      snapshots: { [sid]: makeSnapshot(sid, { head_seq: 10 }) },
      draftRevisionBySession: { [sid]: 5 },
      queuedMessagesBySession: {
        [sid]: [
          { id: 'q-fast-1', sessionId: sid, text: 'Fast item #1', mentions: [], createdAtMs: 1 },
          { id: 'q-fast-2', sessionId: sid, text: 'Fast item #2', mentions: [], createdAtMs: 2 },
        ],
      },
      queuePausedReasonBySession: { [sid]: 'restored_after_restart' },
    })

    // Self-emitted retire_draft echo at rev 5 (!writer_window_id && !cleared) is skipped (0 get_session_draft calls)
    useAppStore.getState().applyStreamDelta({
      kind: 'session_draft_updated',
      session_id: sid,
      revision: 5,
      updated_at_ms: 200,
      cleared: false,
      writer_window_id: undefined,
      seq: 1,
    })
    await flushMicrotasks()
    expect(draftQueryCount).toBe(0)

    // Start continueQueuedMessages -> sends #1 -> fast turn_started + turn_completed arrive while load_session #1 is pending!
    const relayPromise = useAppStore.getState().continueQueuedMessages(sid)
    await flushMicrotasks()
    expect(sentTexts).toEqual(['Fast item #1'])

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_started',
      session_id: sid,
      turn_id: 'turn-21',
      bot_id: 'bot-real',
      attempt_epoch: 1,
      seq: 1,
      backend_id: 'codex-cli',
      model_id: 'gpt-5',
      timestamp_ms: 1_700_000_050_000,
    })
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_completed',
      session_id: sid,
      turn_id: 'turn-21',
      bot_id: 'bot-real',
      attempt_epoch: 1,
      seq: 2,
      committed_seq: 21,
      active_generation_ms: 25,
      output_tokens: 5,
      live_tok_per_sec: null,
    })
    resolveFirstLoad(
      makeSnapshot(sid, {
        head_seq: 21,
        summary: makeSessionSummary(sid, { is_running: false }),
        active_turns: [],
      }),
    )
    await relayPromise
    await flushMicrotasks()

    expect(sentTexts).toEqual(['Fast item #1', 'Fast item #2'])
  })

  it('INV-V46-Q-05 & INV-V46-Q-06: new wave clears sticky pause, and hasUnresolvedTrailingFailure guards truncated snapshots & soft info notices', () => {
    const sid = 'sess-v46-q05'
    useAppStore.setState({
      sessions: [makeSessionSummary(sid)],
      queuePausedReasonBySession: { [sid]: 'previous_turn_failed' },
    })
    useAppStore.getState().noteWaveTurnStarted(sid, 'turn-fresh', {
      session_id: sid,
      turn_id: 'turn-fresh',
      bot_id: 'bot-real',
      attempt_epoch: 1,
      last_seq: 1,
      backend_id: 'codex-cli',
      model_id: 'gpt-5',
      text: '',
      reasoning: '',
      reasoning_elapsed_ms: 0,
      live_tok_per_sec: null,
      tool_receipts: [],
      status: 'streaming',
      error: null,
    })
    expect(useAppStore.getState().queuePausedReasonBySession[sid]).toBeNull()

    // INV-V46-Q-06: Truncated or non-head snapshot returns false
    const truncatedSnap = makeSnapshot(sid, {
      head_seq: 100,
      truncated: true,
      entries: [
        {
          session_id: sid,
          seq: 10,
          timestamp_ms: 100,
          kind: {
            kind: 'system_notice',
            code: 'backend_unavailable',
            message: 'Old error',
            severity: 'alert',
          },
        },
      ],
    })
    expect(hasUnresolvedTrailingFailure(truncatedSnap)).toBe(false)

    const nonHeadSnap = makeSnapshot(sid, {
      head_seq: 50,
      truncated: false,
      entries: [
        {
          session_id: sid,
          seq: 10,
          timestamp_ms: 100,
          kind: {
            kind: 'system_notice',
            code: 'backend_unavailable',
            message: 'Old error',
            severity: 'alert',
          },
        },
      ],
    })
    expect(hasUnresolvedTrailingFailure(nonHeadSnap)).toBe(false)

    // Non-fatal soft info SystemNotice is ignored; real warning/alert error notice returns true
    const softInfoSnap = makeSnapshot(sid, {
      head_seq: 10,
      truncated: false,
      entries: [
        {
          session_id: sid,
          seq: 10,
          timestamp_ms: 100,
          kind: {
            kind: 'system_notice',
            code: 'backend_unavailable',
            message: 'Informational notice',
            severity: 'info',
          },
        },
      ],
    })
    expect(hasUnresolvedTrailingFailure(softInfoSnap)).toBe(false)

    const realFailSnap = makeSnapshot(sid, {
      head_seq: 10,
      truncated: false,
      entries: [
        {
          session_id: sid,
          seq: 10,
          timestamp_ms: 100,
          kind: {
            kind: 'system_notice',
            code: 'backend_unavailable',
            message: 'Upstream down',
            severity: 'warning',
          },
        },
      ],
    })
    expect(hasUnresolvedTrailingFailure(realFailSnap)).toBe(true)
  })
})
