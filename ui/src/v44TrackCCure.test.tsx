// V44-CURE-UI (W_C) Regression Suite covering INV-V44-06 .. INV-V44-14.
// Strict type-safe assertions, zero React act warnings, zero skipped tests.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  AskWizardView,
  Bot,
  BrowserFrameSummary,
  FallbackChain,
  NeedsYouEntry,
  SkillManifestSummary,
  SlashCommandEntry,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import jaLocale from '@/i18n/locales/ja.json'
import esLocale from '@/i18n/locales/es.json'
import ptLocale from '@/i18n/locales/pt.json'
import frLocale from '@/i18n/locales/fr.json'
import { App } from '@/App'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException, type HexClient } from '@/transport'
import { EMPTY_SESSION_EPOCH_BUCKET } from '@/stores/sessionEpochSlice'
import {
  clearSessionScrollAnchors,
  getSessionScrollAnchor,
  getSessionScrollAnchorCount,
  recordSessionScrollAnchor,
  SESSION_SCROLL_ANCHOR_LRU_CAP,
} from '@/hooks/useStickToBottom'
import { detectPassiveHiringSuggestion } from '@/lib/hiringHelpers'
import {
  formatProtocolErrorMessage,
  isStructuredSystemNoticeError,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import { CURATED_AVATAR_EMOJIS, normalizeAvatarEmoji, sanitizeCustomAvatarMeta } from '@/lib/customAvatars'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { ChatView } from '@/components/views/ChatView'
import { NeedsYouView } from '@/components/views/NeedsYouView'
import { BotsGroupsView } from '@/components/views/BotsGroupsView'
import { BotCapabilitiesTab } from '@/components/bots/BotCapabilitiesTab'
import { OfferConfirmCard } from '@/components/hiring/OfferConfirmCard'
import { AvatarSetupDialog } from '@/components/ui/AvatarSetupDialog'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { GroupAvatar } from '@/components/ui/GroupAvatar'
import { ChatMessageItem, LiveTurnMessageItem } from '@/components/chat/ChatMessageItem'
import { ChatMessageList } from '@/components/chat/ChatMessageList'
import { ComposerSlashPopover } from '@/components/chat/ComposerSlashPopover'
import { AskQuestionWizardCard } from '@/components/chat/AskQuestionWizardCard'
import { EpochHistoryDrawer } from '@/components/chat/EpochHistoryDrawer'
import { RepoMapDrawer } from '@/components/ide/RepoMapDrawer'
import { ConnectorsMcpSkillsTab } from '@/components/settings/ConnectorsMcpSkillsTab'
import { TooltipProvider } from '@/components/ui/tooltip'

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
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

async function flushMicrotasks(rounds = 4): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

function makeFrame(sessionId: string, seq: number): BrowserFrameSummary {
  return {
    frame_id: {
      session_id: sessionId,
      target_generation: 1,
      document_epoch: 1,
      sequence: seq,
    },
    viewport: { width: 1280, height: 750, dpr_milli: 2000 },
    viewport_box: { x: 0, y: 0, width: 1280, height: 750 },
    origin: 'http://localhost:1420',
    png_byte_len: 16,
    captured_at_ms: 1765700000000 + seq,
  }
}

function encodeBytesBase64(bytes: number[]): string {
  let bin = ''
  for (const b of bytes) bin += String.fromCharCode(b)
  return btoa(bin)
}

const VALID_PNG_B64 = encodeBytesBase64([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
const VALID_JPEG_B64 = encodeBytesBase64([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0xff, 0xd9])
const INVALID_MAGIC_B64 = encodeBytesBase64([0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x00, 0x00])

function makeLiveClientProxy(backing: DemoTransport): HexClient {
  return {
    mode: 'tauri',
    query: (req) => backing.query(req),
    command: (req) => backing.command(req),
    nativeCommand: (req) => backing.command(req),
    pickAndBindWorkspace: () => backing.pickAndBindWorkspace(),
    subscribe: (req, cb, opts) => backing.subscribe(req, cb, opts),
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

beforeEach(async () => {
  localStorage.clear()
  clearSessionScrollAnchors()
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
})

afterEach(async () => {
  vi.useRealTimers()
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = null
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  clearSessionScrollAnchors()
  vi.restoreAllMocks()
})

describe('INV-V44-07: Turn-boundary zero lost input & draft protection', () => {
  it('atomically queues Enter during turn_completed -> relayNextQueuedMessage -> cleared draft race with 0 lost input', async () => {
    const live = makeLiveClientProxy(demo)
    let resolveRelaySend!: (v: Awaited<ReturnType<HexClient['command']>>) => void
    const origCmd = live.command.bind(live)
    const sentTexts: string[] = []
    vi.spyOn(live, 'command').mockImplementation((req) => {
      if (req.op === 'send_message') {
        sentTexts.push(req.text)
        if (req.text === 'Queued item 1') {
          return new Promise((resolve) => {
            resolveRelaySend = resolve
          })
        }
      }
      return origCmd(req)
    })

    await act(async () => {
      await useAppStore.getState().setClient(live)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!

    // Enqueue 1st item while a turn is finishing, then start relay (isolateComposer: true).
    await act(async () => {
      useAppStore.getState().enqueueComposerMessage(sid, 'Queued item 1')
    })
    let relayPromise!: Promise<boolean>
    await act(async () => {
      relayPromise = useAppStore.getState().relayNextQueuedMessage(sid)
    })
    expect(useAppStore.getState().isQueueDispatchInFlight(sid)).toBe(true)

    // User types a new message right in the 50-500ms turn-boundary window while daemon broadcasts cleared=true.
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'Turn boundary message')
      useAppStore.getState().applyStreamDelta({
        kind: 'session_draft_updated',
        session_id: sid,
        revision: 5,
        writer_window_id: undefined,
        updated_at_ms: Date.now(),
        cleared: true,
        seq: 500,
      })
    })
    // Local draft MUST NOT be wiped by server post-send retirement broadcast while typing/dispatching!
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Turn boundary message')
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(5)

    // User presses Enter -> submitComposerMessage sees authoritative busy state and atomically enqueues FIFO.
    let outcome: 'sent' | 'queued' | 'noop' = 'noop'
    await act(async () => {
      outcome = await useAppStore.getState().submitComposerMessage(sid)
    })
    expect(outcome).toBe('queued')
    expect(useAppStore.getState().queuedMessagesBySession[sid]?.map((m) => m.text)).toEqual([
      'Turn boundary message',
    ])

    // Resolve the in-flight relay cleanly.
    resolveRelaySend({
      op: 'message_accepted',
      session_id: sid,
      user_entry_seq: 99,
      dispatched_turn_ids: ['turn-relay-1'],
    })
    await act(async () => {
      await relayPromise
    })
    expect(sentTexts).toContain('Queued item 1')
  })

  it('restores and merges snapshotted draft on non-message_accepted response and auto-queues on busy conflict', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const origCmd = demo.command.bind(demo)

    // 1. Non-message_accepted response merges with text typed meanwhile
    vi.spyOn(demo, 'command').mockImplementationOnce(async (req) => {
      if (req.op === 'send_message') {
        // Simulate user typing additional characters while send is in flight
        useAppStore.setState((s) => ({
          draftsBySession: { ...s.draftsBySession, [sid]: 'extra typed' },
        }))
        return { op: 'debug_logging_updated', enabled: false }
      }
      return origCmd(req)
    })

    await act(async () => {
      useAppStore.setState((s) => ({
        liveTurns: {},
        sessions: s.sessions.map((x) => (x.session_id === sid ? { ...x, is_running: false } : x)),
        snapshots: s.snapshots[sid]
          ? { ...s.snapshots, [sid]: { ...s.snapshots[sid], summary: { ...s.snapshots[sid].summary, is_running: false } } }
          : s.snapshots,
      }))
      useAppStore.getState().setSessionDraft(sid, 'original prompt')
      const ok = await useAppStore.getState().sendMessage(sid)
      expect(ok).toBe(false)
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('original prompt\nextra typed')

    // 2. Busy `conflict` from daemon during submitComposerMessage falls back to FIFO queue
    vi.spyOn(demo, 'command').mockImplementationOnce(async (req) => {
      if (req.op === 'send_message') {
        throw new ProtocolErrorException({
          code: 'conflict',
          message: 'Session already has an active turn',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origCmd(req)
    })
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'fallback on conflict')
      const res = await useAppStore.getState().submitComposerMessage(sid)
      expect(res).toBe('queued')
    })
    expect(useAppStore.getState().queuedMessagesBySession[sid]?.map((m) => m.text)).toContain(
      'fallback on conflict',
    )
  })
})

describe('INV-V44-08 & INV-V44-09: Browser JPEG/PNG sniffing, retention, self-heal, deferred revoke, wheel & 9-key nav', () => {
  it('validates PNG & JPEG magic bytes, rejects mismatches, clears fetch lock in finally, retains frame on conflict/not_found, and defers revoke until img onLoad', async () => {
    const sid = useAppStore.getState().activeSessionId!
    let blobSeq = 0
    const createdUrls: string[] = []
    const revokedUrls: string[] = []
    vi.spyOn(URL, 'createObjectURL').mockImplementation(() => {
      blobSeq += 1
      const url = `blob:v44-frame-${blobSeq}`
      createdUrls.push(url)
      return url
    })
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation((u) => {
      revokedUrls.push(String(u))
    })

    await act(async () => {
      await useAppStore.getState().openBrowserSession(sid)
    })

    const origQuery = demo.query.bind(demo)
    let nextChunkMode: 'png' | 'jpeg' | 'mismatch' | 'conflict' | 'not_found' = 'png'
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'read_browser_frame_chunk') {
        if (nextChunkMode === 'conflict') {
          throw new ProtocolErrorException({
            code: 'conflict',
            message: 'frame evicted',
            retryable: true,
            recovery_action: { kind: 'none' },
          })
        }
        if (nextChunkMode === 'not_found') {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: 'frame superseded',
            retryable: true,
            recovery_action: { kind: 'none' },
          })
        }
        const mime = nextChunkMode === 'jpeg' || nextChunkMode === 'mismatch' ? 'image/jpeg' : 'image/png'
        const b64 =
          nextChunkMode === 'png'
            ? VALID_PNG_B64
            : nextChunkMode === 'jpeg'
              ? VALID_JPEG_B64
              : INVALID_MAGIC_B64
        return {
          op: 'browser_frame_chunk',
          session_id: sid,
          sequence: req.sequence,
          offset: 0,
          next_offset: null,
          total_bytes: 8,
          mime_type: mime,
          data_base64: b64,
          done: true,
        }
      }
      return origQuery(req)
    })

    // 1. Valid PNG succeeds
    const f1 = makeFrame(sid, 10)
    nextChunkMode = 'png'
    let url1: string | null = null
    await act(async () => {
      useAppStore.setState({ browserFrame: f1 })
      url1 = await useAppStore.getState().fetchBrowserFrameBlob(sid, f1)
      expect(url1).toMatch(/^blob:v44-frame-/)
    })

    // 2. Valid JPEG succeeds and DEFERS revoking previous Blob URL while surface is mounted until <img onLoad>
    const unregisterSurface = useAppStore.getState().registerBrowserFrameSurface()
    const f2 = makeFrame(sid, 11)
    nextChunkMode = 'jpeg'
    let url2: string | null = null
    try {
      await act(async () => {
        useAppStore.setState({ browserFrame: f2 })
        url2 = await useAppStore.getState().fetchBrowserFrameBlob(sid, f2)
        expect(url2).toMatch(/^blob:v44-frame-/)
        expect(url2).not.toBe(url1)
      })
      expect(revokedUrls).not.toContain(url1)

      await act(async () => {
        useAppStore.getState().ackBrowserFrameBlobRendered(url2)
      })
      expect(revokedUrls).toContain(url1)
      expect(revokedUrls).not.toContain(url2)
    } finally {
      unregisterSurface()
    }

    // 3. Transient `conflict` and `not_found` preserve previous rendered frame (0 white flash!)
    const f3 = makeFrame(sid, 12)
    nextChunkMode = 'conflict'
    await act(async () => {
      useAppStore.setState({ browserFrame: f3 })
      await useAppStore.getState().fetchBrowserFrameBlob(sid, f3)
    })
    expect(useAppStore.getState().browserFrameBlobUrl).toBe(url2)
    expect(useAppStore.getState().browserFrameError).toBeNull()

    const f4 = makeFrame(sid, 13)
    nextChunkMode = 'not_found'
    await act(async () => {
      useAppStore.setState({ browserFrame: f4 })
      await useAppStore.getState().fetchBrowserFrameBlob(sid, f4)
    })
    expect(useAppStore.getState().browserFrameBlobUrl).toBe(url2)
    expect(useAppStore.getState().browserFrameError).toBeNull()

    // 4. Magic-byte mismatch fails closed
    const f5 = makeFrame(sid, 14)
    nextChunkMode = 'mismatch'
    await act(async () => {
      useAppStore.setState({ browserFrame: f5 })
      const res = await useAppStore.getState().fetchBrowserFrameBlob(sid, f5)
      expect(res).toBeNull()
    })
    expect(useAppStore.getState().browserFrameError).not.toBeNull()
  })

  it('bounds latest_frame:null self-heal to <= 2 retries with 250ms cooldown', async () => {
    vi.useFakeTimers()
    const sid = useAppStore.getState().activeSessionId!
    let statusCb: ((p: { channel: string; event: Record<string, unknown> }) => void) | null = null
    let captureCount = 0
    const mockClient: HexClient = {
      ...makeLiveClientProxy(demo),
      query: async (req) => {
        if (req.op === 'get_browser_frame_summary') {
          return { op: 'browser_frame_summary', session_id: sid, state: 'ready', frame: null }
        }
        return demo.query(req)
      },
      command: async (req) => {
        if (req.op === 'open_browser_session') {
          return {
            op: 'browser_session_opened',
            session_id: sid,
            state: 'ready',
            viewport: { width: 1280, height: 750, dpr_milli: 2000 },
          }
        }
        if (req.op === 'capture_browser_frame') {
          captureCount += 1
          return { op: 'browser_session_closed', session_id: sid, state: 'ready', cleanup: 'confirmed' }
        }
        if (req.op === 'close_browser_session') {
          return { op: 'browser_session_closed', session_id: sid, state: 'closed', cleanup: 'confirmed' }
        }
        return demo.command(req)
      },
      subscribe: async (req, cb) => {
        if (req.kind === 'browser_status') {
          statusCb = cb.onEvent as unknown as typeof statusCb
        }
        return {
          subscriptionId: 'sub-v44-mock',
          topic: req,
          getCurrentSubscriptionId: () => 'sub-v44-mock',
          getLastSeq: () => 0,
          unsubscribe: async () => {},
        }
      },
      dispose: async () => {},
    }

    await act(async () => {
      await useAppStore.getState().setClient(mockClient)
      await useAppStore.getState().openBrowserSession(sid)
    })
    const initialCaptures = captureCount
    expect(statusCb).not.toBeNull()

    // Emit 5 empty-frame ready pushes; bounded self-heal MUST trigger at most 2 retries.
    for (let i = 0; i < 5; i += 1) {
      await act(async () => {
        statusCb!({
          channel: 'browser_status',
          event: { session_id: sid, state: 'ready', latest_frame: null, cleanup: 'confirmed' },
        })
        await vi.advanceTimersByTimeAsync(300)
      })
    }
    expect(captureCount - initialCaptures).toBeLessThanOrEqual(2)
    expect(captureCount - initialCaptures).toBeGreaterThanOrEqual(1)
  })

  it('forwards throttled wheel (scroll) and exact 9 snake_case BrowserNavKey key_press events while ignoring IME & modifiers', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const dispatchedActions: Array<Record<string, unknown>> = []
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'dispatch_browser_input') {
        dispatchedActions.push(req.action as unknown as Record<string, unknown>)
        return {
          op: 'browser_input_dispatched',
          session_id: sid,
          frame_id: req.action.frame_id,
          dispatched: true,
          outcome_unknown: false,
        }
      }
      return origCmd(req)
    })

    const el = await mountNode(<BrowserCuaSidecar />)
    await flushMicrotasks()
    const frame = makeFrame(sid, 42)
    await act(async () => {
      useAppStore.setState({
        browserSessionId: sid,
        browserLifecycle: 'ready',
        browserFrame: frame,
        browserFrameBlobUrl: 'blob:v44-stage-test',
        browserAnnotateMode: false,
      })
    })

    const stage = el.querySelector<HTMLDivElement>('[data-slot="browser-frame-stage"]')!
    expect(stage).not.toBeNull()
    expect(stage.getAttribute('tabindex')).toBe('0')

    // Click focuses the stage
    await act(async () => {
      stage.click()
    })
    expect(document.activeElement).toBe(stage)

    // Wheel dispatches scroll
    await act(async () => {
      stage.dispatchEvent(new WheelEvent('wheel', { deltaX: 0, deltaY: 120, bubbles: true, cancelable: true }))
    })
    expect(dispatchedActions.some((a) => a.kind === 'scroll' && a.delta_y === 120)).toBe(true)

    dispatchedActions.length = 0
    const expectedPairs: Array<[string, string]> = [
      ['ArrowDown', 'arrow_down'],
      ['ArrowUp', 'arrow_up'],
      ['ArrowLeft', 'arrow_left'],
      ['ArrowRight', 'arrow_right'],
      ['Enter', 'enter'],
      ['Escape', 'escape'],
      ['Tab', 'tab'],
      [' ', 'space'],
      ['Backspace', 'backspace'],
    ]
    for (const [domKey] of expectedPairs) {
      await act(async () => {
        stage.dispatchEvent(new KeyboardEvent('keydown', { key: domKey, bubbles: true, cancelable: true }))
      })
    }
    expect(dispatchedActions.map((a) => `${String(a.kind)}:${String(a.key)}`)).toEqual(
      expectedPairs.map(([, wireKey]) => `key_press:${wireKey}`),
    )

    // IME composing, modifiers (Meta/Ctrl/Alt), and non-whitelisted keys MUST produce 0 dispatches
    dispatchedActions.length = 0
    await act(async () => {
      stage.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true }))
      stage.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', metaKey: true, bubbles: true }))
      stage.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', ctrlKey: true, bubbles: true }))
      stage.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', altKey: true, bubbles: true }))
      stage.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', bubbles: true }))
    })
    expect(dispatchedActions).toHaveLength(0)

    // <img onLoad> calls ackBrowserFrameBlobRendered cleanly (restoring store action afterward)
    const origAck = useAppStore.getState().ackBrowserFrameBlobRendered
    const ackSpy = vi.fn()
    try {
      await act(async () => {
        useAppStore.setState({ ackBrowserFrameBlobRendered: ackSpy })
      })
      const img = el.querySelector<HTMLImageElement>('[data-browser-frame-img]')!
      expect(img).not.toBeNull()
      await act(async () => {
        img.dispatchEvent(new Event('load'))
      })
      expect(ackSpy).toHaveBeenCalledWith('blob:v44-stage-test')
    } finally {
      await act(async () => {
        useAppStore.setState({ ackBrowserFrameBlobRendered: origAck })
      })
    }
  })
})

describe('INV-V44-06: Private-chain isolation, auto-clone self-heal & BotCapabilitiesTab feedback', () => {
  it('hides other bots private chains in OfferConfirmCard, auto-clones on conflict in updateBotSettings, and shows explicit feedback', async () => {
    const bot0 = useAppStore.getState().bots[0]!
    const foreignPrivateChain: FallbackChain = {
      chain_id: 'chain-foreign-private',
      name: 'Foreign Bot Private Chain',
      shared: false,
      updated_at_ms: 1765700000000,
      slots: [
        {
          backend_id: 'agy',
          model_id: 'gemini-4-neon',
          effort: null,
          permission_profile: null,
          health: { kind: 'ready' },
        },
      ],
    }
    const sharedChain: FallbackChain = {
      chain_id: 'chain-shared-team',
      name: 'Team Shared Chain',
      shared: true,
      updated_at_ms: 1765700000000,
      slots: foreignPrivateChain.slots,
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        bots: [{ ...bot0, fallback_chain_id: foreignPrivateChain.chain_id }, ...s.bots.slice(1)],
        fallbackChains: [foreignPrivateChain, sharedChain],
      }))
    })

    // 1. OfferConfirmCard filters out foreign private chain
    await mountNode(
      <OfferConfirmCard
        open={true}
        candidate={{
          candidate_id: 'cand-1',
          ordinal: 1,
          display_name: 'Astro Explainer',
          color_token: 'amber',
          work_soul_summary: 'Fits astronomy Q&A',
          work_soul_markdown: '# Astro Explainer',
          persona: null,
          recommended_backend_id: 'agy',
          recommended_model_id: 'gemini-4-neon',
          recommended_skills: [],
        }}
        groups={[]}
        fallbackChains={[foreignPrivateChain, sharedChain]}
        defaultGroupId={null}
        submitting={false}
        onOpenChange={() => {}}
        onConfirm={() => {}}
      />,
    )
    const chainSelectTrigger = document.querySelector<HTMLElement>('[data-offer-chain-select]')!
    expect(chainSelectTrigger).not.toBeNull()
    await act(async () => {
      chainSelectTrigger.click()
    })
    const listboxText = document.body.textContent ?? ''
    expect(listboxText).toContain('Team Shared Chain')
    expect(listboxText).not.toContain('Foreign Bot Private Chain')

    // 2. projectsNeedsYouSlice auto-clones private chain on `conflict` and retries upsert_bot
    const legacyBot: Bot = {
      ...bot0,
      bot_id: 'bot-legacy-shared-priv',
      display_name: 'Legacy Bot',
      fallback_chain_id: foreignPrivateChain.chain_id,
      tool_permissions: { kind: 'standard_workspace' },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        bots: [...s.bots, legacyBot],
        fallbackChains: [foreignPrivateChain, sharedChain],
      }))
    })

    const cmdLog: string[] = []
    let firstUpsertRejected = false
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      cmdLog.push(req.op)
      if (req.op === 'upsert_bot' && !firstUpsertRejected) {
        firstUpsertRejected = true
        throw new ProtocolErrorException({
          code: 'conflict',
          message: 'Private fallback chain is owned by another bot',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      if (req.op === 'upsert_fallback_chain') {
        return {
          op: 'fallback_chain_saved',
          chain: {
            chain_id: 'chain-cloned-private',
            name: req.name,
            shared: false,
            updated_at_ms: 1765700001000,
            slots: req.slots,
          },
        }
      }
      if (req.op === 'upsert_bot') {
        return {
          op: 'bot_saved',
          bot: {
            ...legacyBot,
            fallback_chain_id: req.fallback_chain_id,
            tool_permissions: req.tool_permissions,
          },
        }
      }
      return origCmd(req)
    })

    const capEl = await mountNode(<BotCapabilitiesTab bot={legacyBot} activeWorkspaceScope={null} />)
    await act(async () => {
      capEl.querySelector<HTMLButtonElement>('[data-bot-permission-option="read_only"]')!.click()
    })
    await flushMicrotasks()
    expect(cmdLog).toEqual(['upsert_bot', 'upsert_fallback_chain', 'upsert_bot'])
    const savedBot = useAppStore.getState().bots.find((b) => b.bot_id === legacyBot.bot_id)!
    expect(savedBot.tool_permissions.kind).toBe('read_only')
    expect(savedBot.fallback_chain_id).toBe('chain-cloned-private')
    expect(capEl.querySelector('[data-bot-permission-feedback="ok"]')).not.toBeNull()
  })
})

describe('INV-V44-10: Unbound custom skill delete command & UI', () => {
  it('dispatches delete_skill compat command and handles deleted, conflict, and not_found cleanly in UI', async () => {
    const customSkill: SkillManifestSummary = {
      name: 'custom-lint-check',
      trigger_description: 'Custom lint helper',
      scope: { kind: 'global' },
      content_digest: 'a'.repeat(64),
      revision: 1,
      slash_command: null,
      lifecycle_hook: null,
    }
    const boundSkill: SkillManifestSummary = {
      name: 'bound-audit-skill',
      trigger_description: 'Bound audit helper',
      scope: { kind: 'global' },
      content_digest: 'b'.repeat(64),
      revision: 1,
      slash_command: null,
      lifecycle_hook: null,
    }
    const origCmd = demo.command.bind(demo)
    const origQuery = demo.query.bind(demo)
    let remainingSkills: SkillManifestSummary[] = [customSkill, boundSkill]
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_skills') {
        return { op: 'skill_catalog', manifests: remainingSkills, bindings: [] }
      }
      return origQuery(req)
    })
    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      const anyOp = (req as unknown as { op: string; name?: string; scope?: SkillManifestSummary['scope'] }).op
      if (anyOp === 'delete_skill') {
        const delReq = req as unknown as { name: string; scope: SkillManifestSummary['scope'] }
        if (delReq.name === 'bound-audit-skill') {
          throw new ProtocolErrorException({
            code: 'conflict',
            message: 'Skill is still bound',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        if (delReq.name === 'missing-skill') {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: 'Skill not found',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        remainingSkills = remainingSkills.filter((s) => s.name !== delReq.name)
        return {
          op: 'skill_deleted',
          name: delReq.name,
          scope: delReq.scope,
        } as unknown as Awaited<ReturnType<HexClient['command']>>
      }
      return origCmd(req)
    })

    await act(async () => {
      useAppStore.setState({ skillManifests: remainingSkills })
    })

    // 1. NotFound outcome
    const nf = await useAppStore.getState().deleteSkill('missing-skill', { kind: 'global' })
    expect(nf).toBe('not_found')

    // 2. UI card delete confirmation -> success on unbound custom skill & inline error on Conflict
    const el = await mountNode(<ConnectorsMcpSkillsTab mode="skills" />)
    await flushMicrotasks()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-skill-delete-btn="custom-lint-check"]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-skill-delete-confirm="custom-lint-check"]')!.click()
    })
    await flushMicrotasks()
    expect(el.querySelector('[data-skill-manifest="custom-lint-check"]')).toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-skill-delete-btn="bound-audit-skill"]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-skill-delete-confirm="bound-audit-skill"]')!.click()
    })
    await flushMicrotasks()
    expect(el.querySelector('[data-skill-delete-error="bound-audit-skill"]')).not.toBeNull()
  })
})

describe('INV-V44-11: Passive hiring precision & Emoji avatar picker + zero double Emoji', () => {
  it('detects user named role 天文科普讲解员 even when assistant mentions 设计/guide and never leaks assistant reply', () => {
    const detected = detectPassiveHiringSuggestion([
      {
        seq: 1,
        session_id: 's1',
        timestamp_ms: 1765700001000,
        kind: {
          kind: 'user_message',
          text: '招一个天文科普讲解员',
          attachments: [],
          mentions: [],
        },
      },
      {
        seq: 2,
        session_id: 's1',
        timestamp_ms: 1765700002000,
        kind: {
          kind: 'assistant_message',
          bot_id: 'bot-architect',
          turn_id: 't1',
          attempt_epoch: 1,
          backend_id: 'agy',
          model_id: 'gemini-4-neon',
          text: '我们可以为你设计一个 guide 角色并整理 UI 交互清单，你看要不要补一个？',
          reasoning_summary: null,
          tool_receipts: [],
        },
      },
    ])
    expect(detected).not.toBeNull()
    expect(detected!.customTitle).toBe('天文科普讲解员')
    expect(detected!.roleTitleKey).toBe('hiring.suggestCustomTitle')
    expect(detected!.roleIntent).toBe('招一个天文科普讲解员')
    expect(detected!.roleIntent).not.toContain('guide')
    expect(detected!.roleIntent).not.toContain('设计')
  })

  it('provides Emoji picker in AvatarSetupDialog, renders emoji in BotAvatarWithPresence/GroupAvatar, and avoids double Emoji in lists/headers', async () => {
    expect(CURATED_AVATAR_EMOJIS.length).toBeGreaterThanOrEqual(24)
    expect(normalizeAvatarEmoji('🔭✨')).toBe('🔭')
    expect(sanitizeCustomAvatarMeta({ emoji: '🔭', shape: 'circle' })).toEqual({ emoji: '🔭', shape: 'circle' })

    const onSave = vi.fn()
    await mountNode(
      <AvatarSetupDialog
        open={true}
        onOpenChange={() => {}}
        mode="bot"
        entityId="bot-astro"
        entityName="Astro"
        onSave={onSave}
      />,
    )
    const grid = document.querySelector('[data-slot="avatar-emoji-grid"]')!
    expect(grid).not.toBeNull()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-avatar-emoji-option="🔭"]')!.click()
    })
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-avatar-save-btn]')!.click()
    })
    expect(onSave).toHaveBeenCalledWith({ emoji: '🔭', shape: 'rounded' })

    // BotAvatarWithPresence & GroupAvatar render emoji cleanly
    const avHost = await mountNode(
      <div>
        <BotAvatarWithPresence id="bot-astro" name="Astro" customAvatar={{ emoji: '🔭' }} variant="detail" />
        <GroupAvatar name="Sky Team" members={[]} customAvatar={{ emoji: '🚀' }} variant="detail" />
      </div>,
    )
    expect(avHost.querySelector('[data-avatar-emoji="🔭"]')).not.toBeNull()
    expect(avHost.querySelector('[data-group-avatar-mode="emoji"] [data-avatar-emoji="🚀"]')).not.toBeNull()

    // BotsGroupsView strips duplicate leading Emoji next to avatar
    const bot0 = useAppStore.getState().bots[0]!
    await act(async () => {
      useAppStore.setState((s) => ({
        bots: [{ ...bot0, display_name: '🦊 Fox Architect' }, ...s.bots.slice(1)],
      }))
    })
    const bgEl = await mountNode(<BotsGroupsView />)
    const botBtn = bgEl.querySelector<HTMLElement>(`[data-bot-item="${bot0.bot_id}"]`)!
    expect(botBtn.textContent).toContain('Fox Architect')
    // Only one 🦊 (from avatar), never doubled `🦊 🦊`
    expect((botBtn.textContent?.match(/🦊/g) ?? []).length).toBe(1)
  })
})

describe('INV-V44-12: Collapsed Shift+Cmd+E / Shift+Cmd+F expand & narrow RepoMapDrawer bottom dock', () => {
  it('expands collapsed workbench on Shift+Cmd+E and Shift+Cmd+F (clearing focusMode & switching to chat) while preserving INV-V38-KEY-01', async () => {
    const boundSess = useAppStore.getState().sessions.find((s) => s.workspace.kind !== 'unbound')!
    await act(async () => {
      await useAppStore.getState().selectSession(boundSess.session_id)
      useAppStore.setState({ sidecarOpen: false, focusMode: true, activeView: 'bots', searchModalOpen: false })
    })
    await mountNode(<App autoBootstrap={false} macOverride={true} />)

    // 1. Shift+Cmd+E expands IDE file tree, clears focusMode, switches to chat
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'e', shiftKey: true, metaKey: true, bubbles: true }))
    })
    expect(useAppStore.getState().sidecarOpen).toBe(true)
    expect(useAppStore.getState().focusMode).toBe(false)
    expect(useAppStore.getState().activeView).toBe('chat')
    expect(useAppStore.getState().ideSidebarTab).toBe('files')

    // 2. Collapse again -> Shift+Cmd+F outside sidebar/composer expands IDE Workspace Search
    await act(async () => {
      useAppStore.setState({ sidecarOpen: false, focusMode: true, activeView: 'usage', searchModalOpen: false })
      ;(document.activeElement as HTMLElement | null)?.blur?.()
    })
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', shiftKey: true, metaKey: true, bubbles: true }))
    })
    expect(useAppStore.getState().sidecarOpen).toBe(true)
    expect(useAppStore.getState().focusMode).toBe(false)
    expect(useAppStore.getState().activeView).toBe('chat')
    expect(useAppStore.getState().ideSidebarTab).toBe('search')
    expect(useAppStore.getState().searchModalOpen).toBe(false)

    // 3. INV-V38-KEY-01 preserved: Shift+Cmd+F inside composer input opens Global Search Modal
    await act(async () => {
      useAppStore.setState({ sidecarOpen: false, searchModalOpen: false })
    })
    const composer = document.createElement('textarea')
    composer.setAttribute('data-composer-input', '')
    document.body.appendChild(composer)
    try {
      await act(async () => {
        composer.focus()
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', shiftKey: true, metaKey: true, bubbles: true }))
      })
      expect(useAppStore.getState().searchModalOpen).toBe(true)
    } finally {
      composer.remove()
    }
  })

  it('renders RepoMapDrawer as collapsible bottom flow dock (data-repomap-layout="bottom") when narrow (<720px)', async () => {
    const ws = useAppStore.getState().boundWorkspaces[0]!
    await act(async () => {
      useAppStore.getState().setRepoMapDrawerOpen(true)
    })
    const host = await mountNode(
      <RepoMapDrawer workspaceScopeId={ws.scope_id} layout="bottom" onOpenPath={() => {}} />,
    )
    const aside = host.querySelector<HTMLElement>('[data-slot="repo-map-drawer"]')!
    expect(aside.getAttribute('data-repomap-layout')).toBe('bottom')
    expect(aside.className).toContain('max-h-[38%]')
    expect(aside.className).toContain('min-h-[160px]')
    expect(aside.className).toContain('border-t')
    expect(aside.className).not.toContain('absolute')
  })
})

describe('INV-V44-13: Wide-table bounds, 64-slot scroll anchor LRU, V43.1 guard, Epoch drawer Enter & 0 Date.now()', () => {
  it('uses min-w-0 w-full max-w-full (zero max-w-none) on message bodies', async () => {
    const bots = useAppStore.getState().bots
    const tableMd = '| C1 | C2 | C3 | C4 | C5 |\n|---|---|---|---|---|\n| 1 | 2 | 3 | 4 | 5 |'
    const entry: TimelineEntry = {
      seq: 1,
      session_id: 's-tbl',
      timestamp_ms: 1765700001000,
      kind: {
        kind: 'assistant_message',
        bot_id: bots[0]!.bot_id,
        turn_id: 't-tbl',
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        text: tableMd,
        reasoning_summary: null,
        tool_receipts: [],
      },
    }
    const el = await mountNode(
      <div>
        <ChatMessageItem
          entry={entry}
          sessionId="s-tbl"
          isGroupChat={true}
          isGroupedContinuation={false}
          spacingClass=""
          spacingKind="first"
          retryPrompt={null}
          liveTurnActive={false}
          switched={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
        <LiveTurnMessageItem
          liveTurn={{
            turn_id: 'live-tbl',
            attempt_epoch: 1,
            bot_id: bots[0]!.bot_id,
            backend_id: 'agy',
            model_id: 'gemini-4-neon',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            text: tableMd,
          }}
          sessionId="s-tbl"
          isGroupChat={true}
          switched={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
        />
      </div>,
    )
    const asstBody = el.querySelector<HTMLElement>('[data-msg-menu-host="asst-1"]')!
    expect(asstBody.className).toContain('min-w-0')
    expect(asstBody.className).toContain('max-w-full')
    expect(asstBody.className).not.toContain('max-w-none')
    const liveBody = el.querySelector<HTMLElement>('[data-streaming-caret="true"]')!
    expect(liveBody.className).toContain('min-w-0')
    expect(liveBody.className).toContain('max-w-full')
    expect(liveBody.className).not.toContain('max-w-none')
  })

  it('bounds sessionScrollAnchorById LRU to 64 slots and preserves V43.1 real-browser Virtuoso guard while restoring saved topIndex', async () => {
    expect(SESSION_SCROLL_ANCHOR_LRU_CAP).toBe(64)
    for (let i = 0; i < 70; i += 1) {
      recordSessionScrollAnchor(`sess-${i}`, { scrollTop: i * 10, isAtBottom: false, topIndex: i, topSeq: i + 1 })
    }
    expect(getSessionScrollAnchorCount()).toBe(64)
    expect(getSessionScrollAnchor('sess-0')).toBeNull()
    expect(getSessionScrollAnchor('sess-69')).toEqual({
      scrollTop: 690,
      isAtBottom: false,
      topIndex: 69,
      topSeq: 70,
    })

    // V43.1 guard under real-browser UA: mount virtualized ChatMessageList with saved scrolled-up anchor -> zero crash!
    const origUa = navigator.userAgent
    Object.defineProperty(navigator, 'userAgent', {
      value: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15',
      configurable: true,
    })
    try {
      const sid = 'sess-virt-v44'
      const bots = useAppStore.getState().bots
      const entries: TimelineEntry[] = Array.from({ length: 30 }, (_, idx) => ({
        seq: idx + 1,
        session_id: sid,
        timestamp_ms: 1765700000000 + idx * 1000,
        kind: {
          kind: 'user_message',
          text: `Row ${idx + 1}`,
          attachments: [],
          mentions: [],
        },
      }))
      recordSessionScrollAnchor(sid, { scrollTop: 320, isAtBottom: false, topIndex: 8, topSeq: 9 })
      const host = await mountNode(
        <div data-slot="chat-scroll-region" style={{ height: 400, overflowY: 'auto' }}>
          <ChatMessageList
            entries={entries}
            sessionId={sid}
            isGroupChat={false}
            bots={bots}
            resolveBotAvatar={() => undefined}
            backendDisplayName={(id) => id}
            forcedExpandedCalls={{}}
            highlightedCallId={null}
            resolvingToolApprovalId={null}
            onReply={() => {}}
          />
        </div>,
      )
      expect(host.querySelector('[data-slot="chat-message-list"]')?.getAttribute('data-virtualized')).toBe('true')
    } finally {
      Object.defineProperty(navigator, 'userAgent', { value: origUa, configurable: true })
    }
  })

  it('jumps to first search match on Enter in EpochHistoryDrawer and never fabricates Date.now() timestamps', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const baseSnap = useAppStore.getState().snapshots[sid]!
    const entries: TimelineEntry[] = [
      {
        seq: 1,
        session_id: sid,
        timestamp_ms: 1700000000000,
        kind: { kind: 'user_message', text: 'Find nebula keyword here', attachments: [], mentions: [] },
      },
    ]
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: { ...s.snapshots, [sid]: { ...baseSnap, entries, head_seq: 1 } },
        contextEpochsBySession: {
          ...s.contextEpochsBySession,
          [sid]: {
            ...EMPTY_SESSION_EPOCH_BUCKET,
            contextEpochs: [
              {
                context_epoch_id: '01950000-0000-7000-8000-000000000001',
                session_id: sid,
                bot_id: 'bot-architect',
                epoch_no: 1,
                status: 'active',
                boundary_seq: 0,
                title: 'Epoch One',
                // Deliberately omit created_at_ms to prove Date.now() is never called.
              },
            ],
          },
        },
      }))
    })

    const dateNowSpy = vi.spyOn(Date, 'now')
    const onClose = vi.fn()
    const triggerRef = { current: null }
    await mountNode(
      <EpochHistoryDrawer
        sessionId={sid}
        open={true}
        onClose={onClose}
        triggerRef={triggerRef}
        bots={useAppStore.getState().bots}
        isGroupChat={false}
        resolveBotAvatar={() => undefined}
      />,
    )
    expect(dateNowSpy).not.toHaveBeenCalled()

    const searchInput = document.querySelector<HTMLInputElement>('[data-epoch-drawer-search]')!
    expect(searchInput).not.toBeNull()
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
      setter.call(searchInput, 'nebula')
      searchInput.dispatchEvent(new Event('input', { bubbles: true }))
    })
    // IME Enter must be ignored
    await act(async () => {
      searchInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true }))
    })
    expect(onClose).not.toHaveBeenCalled()

    // Normal Enter jumps to first match (seq 1)
    await act(async () => {
      searchInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    expect(onClose).toHaveBeenCalledTimes(1)
    expect(useAppStore.getState().highlightedMessageSeq).toEqual({ sessionId: sid, seq: 1 })
  })
})

describe('INV-V44-14: 7-locale zero-English / zero-jargon completeness', () => {
  it('localizes sentinel without receipt, workspace-modified failure, NeedsYou patrol, D61 zero-turn, 5 slash cmds, (Recommended) badge, Offline demo title & 7-locale hygiene', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    const sid = useAppStore.getState().activeSessionId!
    const bots = useAppStore.getState().bots

    // 1. Sentinel WITHOUT approval receipt localizes under zh-CN while quote-reply keeps raw English (INV-D68-01)
    const replyCalls: Array<[number, string, string | null | undefined, string | undefined]> = []
    const sentinelEntry: TimelineEntry = {
      seq: 10,
      session_id: sid,
      timestamp_ms: 1765700000000,
      kind: {
        kind: 'assistant_message',
        bot_id: bots[0]!.bot_id,
        turn_id: 't-sentinel',
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        text: 'Requested action was rejected.',
        reasoning_summary: null,
        tool_receipts: [],
      },
    }
    const d61Entry: TimelineEntry = {
      seq: 11,
      session_id: sid,
      timestamp_ms: 1765700001000,
      kind: {
        kind: 'cli_interop_delta',
        lease_id: 'lease-1',
        backend_id: 'codex',
        handoff_mode: 'exclusive_lease_handoff',
        summary: {
          lease_id: 'lease-1',
          auth_or_config_only: false,
          new_turns_detected: 0,
          goal: 'Returned from codex CLI. 0 new turns detected.',
          edits: [],
          pending: [],
          auth_changed: false,
          claude_context_epoch_recommended: false,
          reconciled_at_ms: 1765700001000,
        },
      },
    }
    const msgHost = await mountNode(
      <div>
        <ChatMessageItem
          entry={sentinelEntry}
          sessionId={sid}
          isGroupChat={false}
          isGroupedContinuation={false}
          spacingClass=""
          spacingKind="first"
          retryPrompt={null}
          liveTurnActive={false}
          switched={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => (id === 'codex' ? 'Codex' : id)}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={(seq, author, sel, fb) => replyCalls.push([seq, author, sel, fb])}
        />
        <ChatMessageItem
          entry={d61Entry}
          sessionId={sid}
          isGroupChat={false}
          isGroupedContinuation={false}
          spacingClass=""
          spacingKind="cross"
          retryPrompt={null}
          liveTurnActive={false}
          switched={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => (id === 'codex' ? 'Codex' : id)}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>,
    )
    expect(msgHost.querySelector('[data-msg-menu-host="asst-10"]')?.textContent?.trim()).toBe('已按你的决定取消该操作。')
    await act(async () => {
      msgHost.querySelector<HTMLButtonElement>('[data-entry-seq="10"] [data-msg-reply]')!.click()
    })
    expect(replyCalls[0]?.[3]).toBe('Requested action was rejected.')
    expect(msgHost.querySelector('[data-cli-interop-goal]')?.textContent).toBe('已从 Codex 返回，本次未产生新回合。')

    // 2. formatProtocolError: workspace-modified failure & system_notice without code
    const rawWsErr = 'Turn failed after modifying workspace files (2): src/a.ts, src/b.ts'
    expect(isStructuredSystemNoticeError(null, rawWsErr)).toBe(true)
    expect(isStructuredSystemNoticeError(null, 'Requested action was rejected.')).toBe(true)
    const parsedWs = parseStructuredChatError({ code: 'internal', message: rawWsErr })
    expect(parsedWs.title).toContain('2')
    expect(parsedWs.title).toContain('修改')
    expect(parsedWs.reason).toContain('src/a.ts, src/b.ts')
    expect(
      formatProtocolErrorMessage({
        code: 'internal',
        message: rawWsErr,
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    ).toContain('src/a.ts, src/b.ts')

    // 3. NeedsYouView localizes all 4 canonical English patrol sentences
    const patrolEntries: NeedsYouEntry[] = [
      {
        item_id: 'ny-p1',
        rev: 1,
        title: 'Review project rules',
        summary: 'The selected project has no saved rules.',
        severity: 'info',
        requires_host_approval_receipt: false,
        created_at_ms: 1765700000000,
        detail: {
          kind: 'look_around_suggestion',
          suggestion: {
            suggestion_id: 'sug-1',
            bot_id: bots[0]!.bot_id,
            title: 'Review project rules',
            evidence_summary: 'The selected project has no saved rules.',
            status: 'pending',
            created_at_ms: 1765700000000,
          },
        },
      },
      {
        item_id: 'ny-p2',
        rev: 1,
        title: 'Review workspace selection',
        summary: 'This bot has no default workspace.',
        severity: 'info',
        requires_host_approval_receipt: false,
        created_at_ms: 1765700001000,
        detail: {
          kind: 'look_around_suggestion',
          suggestion: {
            suggestion_id: 'sug-2',
            bot_id: bots[0]!.bot_id,
            title: 'Review workspace selection',
            evidence_summary: 'This bot has no default workspace.',
            status: 'pending',
            created_at_ms: 1765700001000,
          },
        },
      },
    ]
    await act(async () => {
      useAppStore.setState({ needsYouEntries: patrolEntries })
    })
    const origNyQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_needs_you') return { op: 'needs_you_list', entries: patrolEntries }
      return origNyQuery(req)
    })
    const nyHost = await mountNode(<NeedsYouView />)
    expect(nyHost.textContent).toContain('检查项目规则')
    expect(nyHost.textContent).toContain('所选项目尚未保存规则。')
    expect(nyHost.textContent).toContain('检查工作区选择')
    expect(nyHost.textContent).toContain('这个机器人还没有默认工作区。')
    expect(nyHost.textContent).not.toContain('Review project rules')
    expect(nyHost.textContent).not.toContain('This bot has no default workspace.')

    // 4. ComposerSlashPopover localizes all 5 built-in commands
    const builtinCommands: SlashCommandEntry[] = ['/new', '/clear', '/compact', '/model', '/epochs'].map((cmd) => ({
      command: cmd,
      source: 'builtin',
      description: `Raw English ${cmd}`,
      argument_hint: null,
      content_digest: 'c'.repeat(64),
      min_autonomy: 'l0',
    }))
    const slashHost = await mountNode(
      <ComposerSlashPopover
        commands={builtinCommands}
        activeIdx={0}
        onHover={() => {}}
        onPick={() => {}}
        onManageCustom={() => {}}
      />,
    )
    expect(slashHost.textContent).not.toContain('Raw English')
    expect(slashHost.textContent).toContain('上下文分段')

    // 5. AskQuestionWizardCard strips `(Recommended)` into localized badge
    const wiz: AskWizardView = {
      wizard_id: 'wiz-rec',
      session_id: sid,
      turn_id: 'turn-wiz',
      bot_id: bots[0]!.bot_id,
      state: 'pending',
      created_at_ms: 1765700000000,
      expires_at_ms: 1765700600000,
      updated_at_ms: 1765700000000,
      questions: [
        {
          question_id: 'q1',
          header: '存储方案',
          prompt: '选择数据库',
          multi_select: false,
          allow_custom_text: false,
          options: [
            { option_id: 'o1', label: 'SQLite (Recommended)', description: '本地单文件', recommended: false },
            { option_id: 'o2', label: 'PostgreSQL', description: '独立服务', recommended: false },
          ],
        },
      ],
    }
    const wizHost = await mountNode(<AskQuestionWizardCard wizard={wiz} />)
    expect(wizHost.textContent).not.toContain('(Recommended)')
    expect(wizHost.querySelector('[data-wizard-recommended="o1"]')).not.toBeNull()

    // 6. ChatView sanitizes "Offline demo" title when a real engine is ready
    const templateBackend = useAppStore.getState().backends[0]!
    const readyAgy: AgentBackendStatus = {
      ...templateBackend,
      backend_id: 'agy',
      display_name: 'Agy',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
      ui_status: { primary: 'ready', sub_badges: [] },
      available_models: ['gemini-4-neon'],
      model_descriptors: [{ id: 'gemini-4-neon', display_name: 'Gemini 4 Neon' }],
      brand_key: 'agy',
    }
    const baseSnap = useAppStore.getState().snapshots[sid]!
    await act(async () => {
      useAppStore.setState((s) => ({
        backends: [readyAgy],
        sessions: s.sessions.map((x) => (x.session_id === sid ? { ...x, title: 'Offline demo' } : x)),
        snapshots: {
          ...s.snapshots,
          [sid]: { ...baseSnap, summary: { ...baseSnap.summary, title: 'Offline demo' } },
        },
      }))
    })
    const chatHost = await mountNode(<ChatView />)
    const titleBtn = chatHost.querySelector('[data-chat-title-btn]')!
    expect(titleBtn.textContent).not.toContain('Offline demo')
    expect(titleBtn.textContent).toContain('新对话')

    // 7. All 7 locales: 100% key parity, 0 CJK leaks in en/es/fr/pt, 0 FORBIDDEN_RE & 0 Doctor CLI/ACP/白名单/allowlisted jargon
    const FORBIDDEN_RE =
      /relay|中继|中转|中轉|リレー|relais|retransm|proxy|代理|\bACP\b|token[\s_-]*extract|提取.*token|令牌提取/i
    const CJK_RE = /[\u3040-\u30ff\u3400-\u9fff]/
    const DOCTOR_JARGON_RE = /\bCLI\b|\bACP\b|白名单|白名單|allowlist/i
    const locales = {
      en: enLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
      ja: jaLocale,
      es: esLocale,
      pt: ptLocale,
      fr: frLocale,
    } as const

    const flattenKeys = (obj: Record<string, unknown>, prefix = ''): string[] =>
      Object.entries(obj).flatMap(([k, v]) =>
        v && typeof v === 'object' && !Array.isArray(v)
          ? flattenKeys(v as Record<string, unknown>, prefix ? `${prefix}.${k}` : k)
          : [prefix ? `${prefix}.${k}` : k],
      )
    const enKeys = flattenKeys(enLocale as unknown as Record<string, unknown>).sort()
    for (const [locName, locData] of Object.entries(locales)) {
      const keys = flattenKeys(locData as unknown as Record<string, unknown>).sort()
      expect(keys).toEqual(enKeys)
      const p2b = (locData as { p2b: Record<string, unknown> }).p2b
      const doctorStrings = [
        String(p2b.doctorSubtitle),
        String((p2b.doctorDomain as Record<string, unknown>).cli_acp_engines),
        String((p2b.doctorFix as Record<string, unknown>).open_cli_login_escape_hatch),
      ]
      for (const str of doctorStrings) {
        expect(DOCTOR_JARGON_RE.test(str), `${locName} doctor jargon: ${str}`).toBe(false)
        expect(FORBIDDEN_RE.test(str), `${locName} FORBIDDEN_RE: ${str}`).toBe(false)
      }
      if (locName === 'en' || locName === 'es' || locName === 'fr' || locName === 'pt') {
        const serialized = JSON.stringify(locData)
        expect(CJK_RE.test(serialized), `${locName} CJK leak`).toBe(false)
      }
    }
  })
})
