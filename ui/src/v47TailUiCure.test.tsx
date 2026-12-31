// V47-UI-TAIL (Track U1-TAIL) Comprehensive Regression Suite (`INV-V47-TAIL-01..11`):
// - INV-V47-TAIL-01: Natural epoch rotation draft retirement (`dispatched_turn_ids: []` force-clear,
//   silent empty-tombstone conflict convergence, zero clobber of newly typed text, sessionEpochSlice defense).
// - INV-V47-TAIL-02: Shared `scrollRef` anchor preservation across session switches (non-virtualized
//   22-entry + virtualized >24-entry paths, pre-switch `prevScrollTopRef` save, bounded 6-frame/500ms
//   stabilization cancelled on user input, `restoringSessionRef` blocking initial-frame `rangeChanged(0)`).
// - INV-V47-TAIL-03: Browser CSS preview/revert frame refresh under `browserAnnotateMode` lock
//   (0 extra CDP captures, unsolicited push lock intact, `brushScreenshotRef` updated, overlay state kept).
// - INV-V47-TAIL-04: Narrow right-pane layout (`@container` 2-row `CssLiveTweakDrawer`, `max-h-[42%]`
//   `browser-p2b-visual-workbench`, non-wrapping `CursorReplayBar`).
// - INV-V47-TAIL-05: Unified `4.8.0` `APP_VERSION` fallback matching `ui/package.json` across all 5 components.
// - INV-V47-TAIL-06: Honest `'user_stopped'` manual-stop queue state, neutral `ComposerQueueBar` badge,
//   `RichToolReceiptCard` rejected vs approved-then-failed differentiation, and `-32xxx` stripping.
// - INV-V47-TAIL-07: `CandidateInterviewStage` 7-locale `prestudy_status` formatting (zero raw `"Studied 1 files"`).
// - INV-V47-TAIL-08: Safe Unicode absolute adapter path predicate (`/tmp/山泉/适配器` vs all rejected vectors).
// - INV-V47-TAIL-10: Accurate branch-switch error localization (`NotFound` + worktree-occupied, never "重复请求")
//   wired into `worktreeGitHubSlice`, `gitSearchSlice`, and `WorktreeGitHubPanel` pre-validation.
// - INV-V47-TAIL-11: Zero-`rehype-raw` safe `<details>`/`<summary>` Markdown rendering (depth <= 4,
//   safe `strong`/`em`/`code`, lists/blockquotes, fenced code preservation, XSS blocking, `<br>` & `file://` intact).
// - 7-locale parity, 0 `FORBIDDEN_RE`, 0 Latin CJK leaks.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type {
  BrowserFrameSummary,
  CanonicalSessionSnapshot,
  CliAdapterManifest,
  CommandRequest,
  CommandResponse,
  HiringSessionView,
  QueryRequest,
  QueryResponse,
  SessionId,
  SessionSummary,
  TimelineEntry,
  ToolReceiptSummary,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException, type HexClient } from '@/transport'
import { APP_VERSION, DEFAULT_APP_VERSION } from '@/lib/appVersion'
import {
  formatBranchSwitchError,
  formatProtocolErrorMessage,
  localizeToolReceiptSummary,
  stripJsonRpcErrorCode,
} from '@/lib/formatProtocolError'
import {
  clearSessionScrollAnchors,
  getSessionScrollAnchor,
  recordSessionScrollAnchor,
  useStickToBottom,
} from '@/hooks/useStickToBottom'
import { isSafeCliAdapterBinPath, validateCliAdapterManifestDraft } from '@/stores/enginesD61Slice'
import { ChatMessageList } from '@/components/chat/ChatMessageList'
import { ComposerQueueBar } from '@/components/chat/ComposerQueueBar'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { CssLiveTweakDrawer } from '@/components/browser/CssLiveTweakDrawer'
import { CursorReplayBar } from '@/components/browser/CursorReplayBar'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'
import { CandidateInterviewStage } from '@/components/hiring/CandidateInterviewStage'
import { DiagnosticsUpdateCard } from '@/components/settings/DiagnosticsUpdateCard'
import { AboutLicensesPanel } from '@/components/settings/AboutLicensesPanel'
import { SidebarFooterDock } from '@/components/shell/SidebarFooterDock'
import { UpdateCenterPopover } from '@/components/shell/UpdateCenterPopover'
import { HexCliStatusCard } from '@/components/engines/HexCliStatusCard'
import { MarkdownBody } from '@/components/MarkdownBody'
import { TooltipProvider } from '@/components/ui/tooltip'
import uiPackageJson from '../package.json'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const VALID_PNG_BASE64_A =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
const VALID_PNG_BASE64_B =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

let root: Root | null = null
let host: HTMLElement | null = null

async function mountNode(node: ReactNode): Promise<HTMLElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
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

function makeSummary(sid: SessionId, overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    session_id: sid,
    host_id: { kind: 'local_host' },
    title: 'V47 Tail Test',
    target: { kind: 'direct_bot', bot_id: 'bot-tail' },
    workspace: { kind: 'unbound' },
    last_seq: 2,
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
  entries: TimelineEntry[],
  summaryOverrides: Partial<SessionSummary> = {},
): CanonicalSessionSnapshot {
  const headSeq = entries.length > 0 ? entries[entries.length - 1].seq : 0
  return {
    summary: makeSummary(sid, { last_seq: headSeq, ...summaryOverrides }),
    from_seq: 0,
    head_seq: headSeq,
    entries,
    active_turns: [],
    truncated: false,
  }
}

function makeTimelineEntries(sid: SessionId, count: number, textPad = ''): TimelineEntry[] {
  const out: TimelineEntry[] = []
  for (let i = 1; i <= count; i += 1) {
    out.push({
      session_id: sid,
      seq: i,
      timestamp_ms: 1_700_000_000_000 + i * 1_000,
      kind:
        i % 2 === 1
          ? {
              kind: 'user_message',
              text: `Station ${i} user message ${textPad}`,
              attachments: [],
              mentions: [],
            }
          : {
              kind: 'assistant_message',
              turn_id: `turn-${i}`,
              bot_id: 'bot-tail',
              attempt_epoch: 1,
              backend_id: 'codex_cli',
              model_id: 'gpt-5-codex',
              text: `Station ${i} assistant reply ${textPad}`,
              tool_receipts: [],
            },
    })
  }
  return out
}

function makeFrame(sid: SessionId, sequence: number, docEpoch = 7, byteLen = 68): BrowserFrameSummary {
  return {
    frame_id: {
      session_id: sid,
      target_generation: 1,
      document_epoch: docEpoch,
      sequence,
    },
    viewport: { width: 1280, height: 750, dpr_milli: 1000 },
    viewport_box: { x: 0, y: 0, width: 1280, height: 750 },
    origin: 'http://127.0.0.1:4173',
    png_byte_len: byteLen,
    captured_at_ms: 1_700_000_000_000 + sequence,
  }
}

function makeLiveClient(handlers: {
  query?: (req: QueryRequest) => Promise<QueryResponse>
  command?: (req: CommandRequest) => Promise<CommandResponse>
}): HexClient {
  const base = new DemoTransport()
  return {
    mode: 'tauri',
    query: handlers.query ?? ((req) => base.query(req)),
    command: handlers.command ?? ((req) => base.command(req)),
    subscribe: async (topic) => ({
      subscriptionId: 'sub-tail-1',
      topic,
      getCurrentSubscriptionId: () => 'sub-tail-1',
      getLastSeq: () => 0,
      unsubscribe: async () => {},
    }),
    unsubscribe: async () => {},
    pickAndBindWorkspace: () => base.pickAndBindWorkspace(),
    setResyncHandler: (fn) => base.setResyncHandler(fn),
    setHostErrorHandler: (fn) => base.setHostErrorHandler(fn),
    setHostCommandAckHandler: (fn) => base.setHostCommandAckHandler(fn),
    setWorkspaceBoundHandler: (fn) => base.setWorkspaceBoundHandler(fn),
    getDaemonInstanceEpoch: () => base.getDaemonInstanceEpoch(),
    dispose: () => base.dispose(),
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
  clearSessionScrollAnchors()
  useAppStore.getState().resetComposerQueueTransient()
  useAppStore.getState().resetVisualOverlayState()
  useAppStore.getState().resetContextEpochState()
  useAppStore.getState().resetGitSearchState()
  useAppStore.setState({
    client: new DemoTransport(),
    upgradeStatus: null,
    appUpdateInfo: null,
    toasts: [],
  })
  await act(async () => {
    await i18n.changeLanguage('en')
  })
  vi.restoreAllMocks()
})

describe('V47-UI-TAIL (Track U1-TAIL) Regression Suite', () => {
  it('INV-V47-TAIL-01: natural epoch rotation retires server draft cleanly, converges empty tombstones without conflict banner, and never clobbers newly typed text', async () => {
    const sid = 'sess-tail-01'
    let serverDraftText = '请换个话题开新段落'
    let serverRev = 3
    const savedTexts: string[] = []
    let simulateEmptyTombstoneConflictOnce = true

    const liveClient = makeLiveClient({
      command: async (req) => {
        if (req.op === 'send_message') {
          // Natural epoch rotation early-return path: 0 dispatched turns
          return { op: 'message_accepted', session_id: sid, user_entry_seq: 1, dispatched_turn_ids: [] }
        }
        if (req.op === 'save_session_draft') {
          savedTexts.push(req.text)
          if (simulateEmptyTombstoneConflictOnce && req.text === '') {
            simulateEmptyTombstoneConflictOnce = false
            serverDraftText = ''
            serverRev = 4
            return {
              op: 'session_draft_conflict',
              conflict: {
                session_id: sid,
                server_revision: serverRev,
                server_text: '',
                server_stashed_text: null,
                server_writer_window_id: '',
                server_updated_at_ms: Date.now(),
              },
            }
          }
          serverDraftText = req.text
          serverRev += 1
          return {
            op: 'session_draft_saved',
            session_id: sid,
            updated_at_ms: Date.now(),
            attachment_count: 0,
            cleared: req.text === '',
            revision: serverRev,
          }
        }
        if (req.op === 'rotate_context_epoch') {
          return {
            op: 'context_epoch_rotated',
            session_id: sid,
            rotation_id: '0194b820-0000-7000-8000-000000000001',
            divider_seq: 5,
            active_epochs: [],
          }
        }
        return { op: 'ack' } as unknown as CommandResponse
      },
      query: async (req) => {
        if (req.op === 'get_session_draft') {
          return {
            op: 'session_draft',
            draft: serverDraftText
              ? {
                  session_id: sid,
                  text: serverDraftText,
                  attachments: [],
                  stashed_text: null,
                  updated_at_ms: Date.now(),
                  revision: serverRev,
                  writer_window_id: '',
                }
              : null,
          }
        }
        if (req.op === 'load_session') {
          return { op: 'session_loaded', snapshot: makeSnapshot(sid, []) }
        }
        if (req.op === 'list_context_epochs') {
          return { op: 'context_epoch_list', session_id: sid, room_boundary_seq: 5, epochs: [], member_usage: [] }
        }
        return { op: 'pong' } as unknown as QueryResponse
      },
    })

    useAppStore.setState({
      client: liveClient,
      activeSessionId: sid,
      sessions: [makeSummary(sid)],
      snapshots: { [sid]: makeSnapshot(sid, []) },
      draftsBySession: { [sid]: serverDraftText },
      draftRevisionBySession: { [sid]: serverRev },
    })

    // 1. Send triggers MessageAccepted { dispatched_turn_ids: [] } -> forces empty server draft flush
    const ok = await useAppStore.getState().sendMessage(sid)
    expect(ok).toBe(true)
    await flushMicrotasks()

    expect(savedTexts).toContain('')
    // Empty tombstone conflict converged silently with zero conflict banner
    expect(useAppStore.getState().draftConflictBySession[sid]).toBeNull()
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(4)

    // 2. Switching away & re-hydrating keeps draft empty (zero old sentence re-concatenation)
    await useAppStore.getState().hydrateSessionDraft(sid)
    expect(useAppStore.getState().draftsBySession[sid]).toBe('')

    // 3. Defense-in-depth: newly typed user text is NEVER clobbered by epoch rotation flush
    useAppStore.setState((s) => ({
      draftsBySession: { ...s.draftsBySession, [sid]: 'Brand new user input' },
    }))
    await useAppStore.getState().rotateContextEpoch({
      sessionId: sid,
      scope: { kind: 'whole_room' },
      triggerSource: 'manual_ui',
    })
    await flushMicrotasks()
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Brand new user input')
  })

  it('INV-V47-TAIL-02: preserves shared scrollRef anchor across non-virtualized and virtualized session switches without clamping to 0', async () => {
    const longSid = 'sess-long-nonvirt'
    const shortSid = 'sess-short'

    // Part A: Non-virtualized shared scrollRef harness reproducing synchronous DOM clamp to 0 on switch
    function SharedScrollHarness({ sid }: { sid: string }) {
      const count = sid === longSid ? 22 : 2
      const { scrollRef, isAtBottom, onScroll, onWheel } = useStickToBottom([count], 48, sid)
      return (
        <div
          ref={scrollRef}
          onScroll={onScroll}
          onWheel={onWheel}
          data-testid="shared-scroller"
          data-is-at-bottom={String(isAtBottom)}
        >
          <div>
            {Array.from({ length: count }, (_, idx) => (
              <div key={idx} data-message-seq={idx + 1}>
                Row {idx + 1}
              </div>
            ))}
          </div>
        </div>
      )
    }

    const container = await mountNode(<SharedScrollHarness sid={longSid} />)
    const scroller = container.querySelector<HTMLDivElement>('[data-testid="shared-scroller"]')!
    let mockScrollHeight = 2200
    const mockClientHeight = 500
    Object.defineProperty(scroller, 'scrollHeight', {
      configurable: true,
      get: () => mockScrollHeight,
    })
    Object.defineProperty(scroller, 'clientHeight', {
      configurable: true,
      get: () => mockClientHeight,
    })

    // User scrolls up to station 4 (scrollTop = 640) in long session
    await act(async () => {
      scroller.scrollTop = 640
      scroller.dispatchEvent(new Event('scroll', { bubbles: true }))
    })
    expect(scroller.getAttribute('data-is-at-bottom')).toBe('false')
    expect(getSessionScrollAnchor(longSid)?.scrollTop).toBe(640)

    // Switch to short session: simulate browser synchronously clamping shared scroller.scrollTop to 0 BEFORE layout effect
    await act(async () => {
      mockScrollHeight = 200
      scroller.scrollTop = 0
      root!.render(
        <TooltipProvider delayDuration={0}>
          <SharedScrollHarness sid={shortSid} />
        </TooltipProvider>,
      )
    })

    // Long session anchor MUST still hold 640 (never overwritten with clamped 0!)
    expect(getSessionScrollAnchor(longSid)?.scrollTop).toBe(640)
    expect(getSessionScrollAnchor(longSid)?.isAtBottom).toBe(false)

    // Switch back to long session -> restores 640 and keeps isAtBottom === false
    await act(async () => {
      mockScrollHeight = 2200
      root!.render(
        <TooltipProvider delayDuration={0}>
          <SharedScrollHarness sid={longSid} />
        </TooltipProvider>,
      )
    })
    expect(scroller.scrollTop).toBe(640)
    expect(scroller.getAttribute('data-is-at-bottom')).toBe('false')

    // User wheel cancels stabilization immediately
    await act(async () => {
      scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true }))
      scroller.scrollTop = 420
      scroller.dispatchEvent(new Event('scroll', { bubbles: true }))
    })
    expect(scroller.scrollTop).toBe(420)

    // Part B: Virtualized ChatMessageList (> 24 entries) preserves saved anchor and blocks initial rangeChanged(0) pollution
    const virtSid = 'sess-long-virt'
    const virtEntries = makeTimelineEntries(virtSid, 30)
    recordSessionScrollAnchor(virtSid, {
      scrollTop: 960,
      isAtBottom: false,
      topIndex: 7,
      topSeq: 8,
    })

    const virtHost = await mountNode(
      <div data-slot="chat-scroll-region" style={{ height: 500, overflowY: 'auto' }}>
        <ChatMessageList
          entries={virtEntries}
          sessionId={virtSid}
          isGroupChat={false}
          bots={[]}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
          hostIsAtBottom={false}
        />
      </div>,
    )
    const listEl = virtHost.querySelector('[data-slot="chat-message-list"]')
    expect(listEl?.getAttribute('data-virtualized')).toBe('true')
    // Saved virtualized anchor was NOT overwritten to topIndex=0/topSeq=1 on mount
    expect(getSessionScrollAnchor(virtSid)?.topSeq).toBe(8)
    expect(getSessionScrollAnchor(virtSid)?.topIndex).toBe(7)
    expect(getSessionScrollAnchor(virtSid)?.isAtBottom).toBe(false)
  })

  it('INV-V47-TAIL-03: CSS preview and revert refresh frozen frame via get_browser_frame_summary (0 extra CDP captures) while keeping annotate lock and overlay state', async () => {
    const sid = 'sess-tail-03'
    const docEpoch = 11
    let currentFrame = makeFrame(sid, 9299, docEpoch, 68)
    let currentPng = VALID_PNG_BASE64_A
    let captureCount = 0
    let summaryQueryCount = 0

    const origCreateObjectURL = URL.createObjectURL
    const origRevokeObjectURL = URL.revokeObjectURL
    let blobSeq = 0
    URL.createObjectURL = vi.fn(() => `blob:tail-test-${++blobSeq}`)
    URL.revokeObjectURL = vi.fn()

    try {
      const liveClient = makeLiveClient({
        command: async (req) => {
          if (req.op === 'capture_browser_frame') {
            captureCount += 1
            return { op: 'browser_frame_captured', frame: currentFrame }
          }
          if (req.op === 'preview_browser_css_edits') {
            currentFrame = makeFrame(sid, 9300, docEpoch, 70)
            currentPng = VALID_PNG_BASE64_B
            return {
              op: 'browser_css_edits_previewed',
              session_id: sid,
              patch: {
                trust: 'untrusted_web_content',
                document_epoch: docEpoch,
                entries: [
                  {
                    ref_index: 1,
                    selector: '.hero-title',
                    property: 'color',
                    before: 'rgb(0, 0, 0)',
                    after: '#2563eb',
                  },
                ],
                requires_human_confirmation: true,
              },
            }
          }
          if (req.op === 'revert_browser_css_edits') {
            currentFrame = makeFrame(sid, 9301, docEpoch, 68)
            currentPng = VALID_PNG_BASE64_A
            return { op: 'browser_css_edits_reverted', session_id: sid, document_epoch: docEpoch }
          }
          return { op: 'ack' } as unknown as CommandResponse
        },
        query: async (req) => {
          if (req.op === 'get_browser_frame_summary') {
            summaryQueryCount += 1
            return {
              op: 'browser_frame_summary',
              session_id: sid,
              state: 'ready',
              frame: currentFrame,
            }
          }
          if (req.op === 'read_browser_frame_chunk') {
            const bytes = Uint8Array.from(atob(currentPng), (c) => c.charCodeAt(0))
            return {
              op: 'browser_frame_chunk',
              session_id: sid,
              sequence: req.sequence,
              mime_type: 'image/png',
              offset: 0,
              total_bytes: bytes.byteLength,
              data_base64: currentPng,
              done: true,
            }
          }
          return { op: 'pong' } as unknown as QueryResponse
        },
      })

      useAppStore.setState({
        client: liveClient,
        browserSessionId: sid,
        browserLifecycle: 'ready',
        browserAnnotateMode: true,
        browserFrame: currentFrame,
        visualDocumentEpoch: docEpoch,
        pickedElements: [
          {
            trust: 'untrusted_web_content',
            frame_id: currentFrame.frame_id,
            document_epoch: docEpoch,
            css_selector: '.hero-title',
            tag: 'h1',
            bbox: { x: 10, y: 10, width: 200, height: 40 },
            requires_human_confirmation: true,
          },
        ],
        brushStrokes: [
          {
            kind: { kind: 'rectangle' },
            points: [
              { x_permille: 100, y_permille: 100 },
              { x_permille: 300, y_permille: 200 },
            ],
            anchored_element_indices: [1],
          },
        ],
        brushScreenshotRef: 'a'.repeat(64),
      })

      const prevRef = useAppStore.getState().brushScreenshotRef
      const patch = await useAppStore.getState().previewBrowserCssEdits(sid, docEpoch, [
        {
          ref_index: 1,
          selector: '.hero-title',
          style_sheet_id: null,
          property: 'color',
          value: '#2563eb',
        },
      ])
      expect(patch?.entries).toHaveLength(1)
      expect(captureCount).toBe(0)
      expect(summaryQueryCount).toBe(1)
      expect(useAppStore.getState().browserFrame?.frame_id.sequence).toBe(9300)
      expect(useAppStore.getState().pickedElements).toHaveLength(1)
      expect(useAppStore.getState().brushStrokes).toHaveLength(1)
      expect(useAppStore.getState().cssDiffPatch?.entries).toHaveLength(1)
      const afterPreviewRef = useAppStore.getState().brushScreenshotRef
      expect(afterPreviewRef).not.toBe(prevRef)
      expect(afterPreviewRef).toMatch(/^[0-9a-f]{64}$/)

      const reverted = await useAppStore.getState().revertBrowserCssEdits(sid, docEpoch, { kind: 'all' })
      expect(reverted).toBe(true)
      expect(captureCount).toBe(0)
      expect(summaryQueryCount).toBe(2)
      expect(useAppStore.getState().browserFrame?.frame_id.sequence).toBe(9301)
      expect(useAppStore.getState().pickedElements).toHaveLength(1)
      expect(useAppStore.getState().brushStrokes).toHaveLength(1)
      expect(useAppStore.getState().brushScreenshotRef).not.toBe(afterPreviewRef)
    } finally {
      URL.createObjectURL = origCreateObjectURL
      URL.revokeObjectURL = origRevokeObjectURL
    }
  })

  it('INV-V47-TAIL-04: narrow right-pane CssLiveTweakDrawer uses @container 2-row layout, visual workbench caps height at 42%, and CursorReplayBar stays single-row unclipped', async () => {
    const sid = 'sess-tail-04'
    useAppStore.setState({
      activeSessionId: sid,
      sessions: [makeSummary(sid)],
      snapshots: { [sid]: makeSnapshot(sid, []) },
      browserSessionId: sid,
      browserLifecycle: 'ready',
      browserAnnotateMode: true,
      browserFrame: makeFrame(sid, 1, 1),
      visualDocumentEpoch: 1,
      pickedElements: [
        {
          trust: 'untrusted_web_content',
          frame_id: makeFrame(sid, 1, 1).frame_id,
          document_epoch: 1,
          css_selector: '.cta-btn',
          tag: 'button',
          bbox: { x: 10, y: 10, width: 100, height: 32 },
          requires_human_confirmation: true,
        },
      ],
      cursorSamples: [
        { t_ms: 0, x_permille: 120, y_permille: 200, kind: 'move' },
        { t_ms: 250, x_permille: 450, y_permille: 300, kind: 'click' },
      ],
      cursorKeyframes: [
        { t_ms: 250, reason: 'click', asset_ref: 'kf-1' },
      ],
    })

    const el = await mountNode(
      <div>
        <CssLiveTweakDrawer sessionId={sid} />
        <CursorReplayBar activeIndex={0} onActiveIndexChange={() => {}} />
        <BrowserCuaSidecar />
      </div>,
    )

    const drawer = el.querySelector('[data-slot="css-live-tweak-drawer"]')!
    expect(drawer.className).toContain('@container')
    const applyBtn = drawer.querySelector('[data-css-apply-btn]')!
    expect(applyBtn.className).toContain('shrink-0')
    expect(applyBtn.parentElement?.className).toContain('col-span-2')
    expect(applyBtn.parentElement?.className).toContain('min-w-0')
    expect(drawer.innerHTML).toContain('@[600px]:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_minmax(0,1.4fr)]')

    const scrubber = el.querySelector('[data-cursor-replay-scrubber]')!
    expect(scrubber.className).toContain('min-w-[64px]')
    const timeLabel = el.querySelector('[data-cursor-replay-time]')!
    expect(timeLabel.className).toContain('shrink-0')
    expect(timeLabel.className).toContain('whitespace-nowrap')
    const keyframesList = el.querySelector('[data-cursor-keyframes-list]')!
    expect(keyframesList.className).toContain('overflow-x-auto')
    expect(keyframesList.className).not.toContain('flex-wrap')

    const workbench = el.querySelector('[data-slot="browser-p2b-visual-workbench"]')!
    expect(workbench.className).toContain('max-h-[42%]')
    expect(workbench.className).toContain('shrink-0')
    expect(workbench.className).toContain('overflow-y-auto')
  })

  it('INV-V47-TAIL-05: APP_VERSION equals 4.14.0 matching ui/package.json and all 5 version surfaces render 4.14.0 with zero 0.2.0/0.3.5 fallback literals', async () => {
    expect(DEFAULT_APP_VERSION).toBe('4.14.0')
    expect(APP_VERSION).toBe('4.14.0')
    expect(uiPackageJson.version).toBe('4.14.0')

    useAppStore.setState({
      upgradeStatus: null,
      appUpdateInfo: null,
      cliStatus: 'installed',
    })

    const el = await mountNode(
      <div>
        <DiagnosticsUpdateCard onCloseDialog={() => {}} />
        <AboutLicensesPanel />
        <SidebarFooterDock collapsed={false} />
        <UpdateCenterPopover />
        <HexCliStatusCard modeOverride="installed" />
      </div>,
    )

    expect(el.querySelector('[data-upgrade-current-version]')?.textContent).toBe('4.14.0')
    expect(el.querySelector('[data-slot="about-licenses-panel"]')?.textContent).toContain('4.14.0')
    expect(el.querySelector('[data-hex-cli-path]')?.textContent).toContain('v4.14.0')
    expect(el.textContent).not.toContain('0.2.0')
    expect(el.textContent).not.toContain('0.3.5')

    // Open UpdateCenterPopover -> idle state shows v4.14.0
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-updates-badge-btn]')?.click()
    })
    const pop = document.querySelector('[data-slot="unified-updates-popover"]')
    expect(pop?.textContent).toContain('v4.14.0')
    expect(pop?.textContent).not.toContain('0.2.0')

    // Static check: zero hardcoded '0.2.0' / '0.3.5' fallback literals across all 5 component files
    const fsSpecifier = 'node:fs'
    const fsMod = (await import(/* @vite-ignore */ fsSpecifier)) as {
      readFileSync: (p: string, enc: string) => string
    }
    const versionFiles = [
      'src/components/settings/DiagnosticsUpdateCard.tsx',
      'src/components/settings/AboutLicensesPanel.tsx',
      'src/components/shell/SidebarFooterDock.tsx',
      'src/components/shell/UpdateCenterPopover.tsx',
      'src/components/engines/HexCliStatusCard.tsx',
    ]
    for (const rel of versionFiles) {
      const src = fsMod.readFileSync(rel, 'utf8')
      expect(src, `${rel} must not hardcode 0.2.0`).not.toContain("'0.2.0'")
      expect(src, `${rel} must not hardcode 0.3.5`).not.toContain("'0.3.5'")
    }
  })

  it('INV-V47-TAIL-06: manual stop sets neutral user_stopped paused state, RichToolReceiptCard separates rejected vs approved-then-failed commands, and strips raw -32xxx codes', async () => {
    const sid = 'sess-tail-06'
    const queuedItem = {
      id: 'q-stop-1',
      sessionId: sid,
      text: 'Follow up after stop',
      mentions: [],
      createdAtMs: Date.now(),
    }

    useAppStore.setState({
      activeSessionId: sid,
      sessions: [makeSummary(sid, { is_running: true })],
      queuedMessagesBySession: { [sid]: [queuedItem] },
    })

    // Start a wave turn and manually cancel it -> pausedReason === 'user_stopped', waveHadFailure === false
    useAppStore.getState().noteWaveTurnStarted(sid, 'turn-stop-1', {
      session_id: sid,
      turn_id: 'turn-stop-1',
      bot_id: 'bot-tail',
      attempt_epoch: 1,
      last_seq: 1,
      backend_id: 'codex_cli',
      model_id: 'gpt-5-codex',
      text: '',
      reasoning: '',
      reasoning_elapsed_ms: 0,
      live_tok_per_sec: null,
      tool_receipts: [],
      status: 'streaming',
      error: null,
    })
    const settled = useAppStore.getState().noteWaveTurnSettled(sid, 'turn-stop-1', 'cancelled')
    expect(settled.remainingCount).toBe(0)
    expect(settled.waveHadFailure).toBe(false)
    expect(useAppStore.getState().queuePausedReasonBySession[sid]).toBe('user_stopped')

    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    const barEl = await mountNode(
      <ComposerQueueBar
        items={[queuedItem]}
        isStreaming={false}
        steerCapability="unsupported"
        steerInFlight={false}
        lastSteerOutcome={null}
        hasDraft={false}
        hasStashedDraft={false}
        pausedReason="user_stopped"
        onEdit={() => {}}
        onRemove={() => {}}
        onLiveSteer={() => {}}
        onInterruptAndRequeue={() => {}}
        onInterrupt={() => {}}
        onDismissSteerOutcome={() => {}}
        onToggleStash={() => {}}
      />,
    )
    const stoppedBadge = barEl.querySelector('[data-queue-paused-badge="user_stopped"]')!
    expect(stoppedBadge.textContent).toContain('已手动停止')
    expect(stoppedBadge.textContent).not.toContain('上轮失败')

    // Compare user-rejected vs approved-then-failed native_command receipts
    const rejectedReceipt: ToolReceiptSummary = {
      call_id: 'call-rej',
      tool_name: 'native_command',
      tier: 'write_or_command_card',
      status: 'failed',
      summary: 'User denied tool execution',
      affected_target: 'rm -rf tmp',
      payload: {
        kind: 'approval',
        approval_id: 'apr-rej',
        tool_name: 'native_command',
        target: 'rm -rf tmp',
        tier: 'l2',
        requires_host_approval_receipt: false,
        resolution: 'rejected',
      },
    }
    const approvedFailedReceipt: ToolReceiptSummary = {
      call_id: 'call-fail',
      tool_name: 'native_command',
      tier: 'write_or_command_card',
      status: 'failed',
      summary: 'JSON-RPC error -32003: command exited with status 2: file not found',
      affected_target: 'cat missing.txt',
      payload: {
        kind: 'approval',
        approval_id: 'apr-fail',
        tool_name: 'native_command',
        target: 'cat missing.txt',
        tier: 'l1',
        requires_host_approval_receipt: false,
        resolution: 'approved_once',
      },
    }

    const cardsEl = await mountNode(
      <div className="flex flex-col gap-2">
        <RichToolReceiptCard receipt={rejectedReceipt} turnId="t1" sessionId={sid} forcedExpanded />
        <RichToolReceiptCard receipt={approvedFailedReceipt} turnId="t1" sessionId={sid} forcedExpanded />
      </div>,
    )

    const rejCard = cardsEl.querySelector('[data-tool-call-id="call-rej"]')!
    expect(rejCard.getAttribute('data-tool-header-icon')).toBe('shield')
    expect(rejCard.querySelector('[data-approval-execution-failed]')).toBeNull()

    const failCard = cardsEl.querySelector('[data-tool-call-id="call-fail"]')!
    expect(failCard.getAttribute('data-tool-header-icon')).toBe('terminal')
    expect(failCard.textContent).toContain('退出码 2')
    const failAlert = failCard.querySelector('[data-approval-execution-failed]')!
    expect(failAlert).not.toBeNull()
    expect(failAlert.textContent).not.toContain('-32003')

    // -32xxx stripping helpers
    expect(stripJsonRpcErrorCode('JSON-RPC error -32003: Workspace action denied or failed')).toBe(
      'Workspace action denied or failed',
    )
    expect(
      localizeToolReceiptSummary('RPC error (-32603): Workspace action denied or failed', {
        failed: true,
        approved: true,
      }),
    ).not.toContain('-32603')
    expect(
      formatProtocolErrorMessage({
        code: 'internal',
        message: 'JSON-RPC error -32003: something went wrong',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    ).not.toContain('-32003')
  })

  it('INV-V47-TAIL-07: CandidateInterviewStage formats prestudy_status across locales without exposing raw English "Studied 1 files"', async () => {
    const hiringSession: HiringSessionView = {
      hiring_id: 'hire-tail-07',
      state: 'interviewing',
      role_intent: '灯会导游',
      workspace_scope_id: null,
      prestudy_status: { kind: 'completed', scanned_files: 1, estimated_tokens: 79 },
      prestudy_summary: 'Studied 1 files (~79 tokens)',
      current_candidate: {
        candidate_id: 'cand-1',
        ordinal: 1,
        display_name: '阿明',
        color_token: 'blue',
        work_soul_summary: '擅长灯会路线讲解与人流疏导。',
        work_soul_markdown: '# 阿明\n擅长灯会路线讲解与人流疏导。',
        recommended_model_id: 'gpt-5-codex',
        recommended_skills: [],
        recommended_mcp_servers: [],
      },
      swap_count: 0,
      max_swaps: 8,
      interview_turns: [],
      peer_reviews: [],
      created_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_000_000,
      expires_at_ms: 1_700_086_400_000,
    }

    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const zhEl = await mountNode(
      <CandidateInterviewStage
        session={hiringSession}
        effectivePersona={{}}
        onInterviewPersonaChange={() => {}}
        streamingText=""
        submitting={false}
        hasEligibleVeterans={false}
        composerDraft=""
        onComposerDraftChange={() => {}}
        onSendTurn={() => {}}
        onSwapCandidate={() => {}}
        onOpenPeerReview={() => {}}
        onOpenOffer={() => {}}
        onRequestExit={() => {}}
      />,
    )
    const prestudyEl = zhEl.querySelector('[data-hiring-prestudy-summary]')!
    expect(prestudyEl).not.toBeNull()
    expect(prestudyEl.textContent).toContain('已只读预研 1 个文件')
    expect(prestudyEl.textContent).toContain('79')
    expect(prestudyEl.textContent).not.toContain('Studied 1 files')

    await act(async () => {
      await i18n.changeLanguage('ja')
    })
    const jaEl = await mountNode(
      <CandidateInterviewStage
        session={{ ...hiringSession, prestudy_status: { kind: 'skipped_by_user' } }}
        effectivePersona={{}}
        onInterviewPersonaChange={() => {}}
        streamingText=""
        submitting={false}
        hasEligibleVeterans={false}
        composerDraft=""
        onComposerDraftChange={() => {}}
        onSendTurn={() => {}}
        onSwapCandidate={() => {}}
        onOpenPeerReview={() => {}}
        onOpenOffer={() => {}}
        onRequestExit={() => {}}
      />,
    )
    expect(jaEl.querySelector('[data-hiring-prestudy-summary]')?.textContent).toContain('1 件のファイル')
    expect(jaEl.querySelector('[data-hiring-prestudy-summary]')?.textContent).not.toContain('Studied 1 files')
  })

  it('INV-V47-TAIL-08: safe Unicode absolute adapter path predicate accepts /tmp/山泉/适配器 and rejects all unsafe vectors', () => {
    // Valid ASCII & Unicode paths
    expect(isSafeCliAdapterBinPath('/tmp/山泉/适配器')).toBe(true)
    expect(isSafeCliAdapterBinPath('/usr/local/bin/custom_cli-1.0')).toBe(true)
    expect(isSafeCliAdapterBinPath('/opt/日本語/ツール')).toBe(true)

    const validManifest: CliAdapterManifest = {
      manifest_id: 'custom-cjk',
      display_name: '山泉适配器',
      bin_path: '/tmp/山泉/适配器',
      bin_sha256: null,
      new_args: ['--json'],
      resume_args: ['--resume', '{session_id}'],
      env_allowlist: ['LANG'],
      session_id_regex: '^[A-Za-z0-9_-]+$',
      transcript_glob: null,
    }
    expect(validateCliAdapterManifestDraft(validManifest)).toBeNull()

    // Rejected vectors
    const rejectedPaths = [
      '',
      '/',
      'tmp/山泉/适配器', // relative
      '/tmp/../etc/passwd', // parent traversal
      '/tmp/./bin', // dot segment
      '/tmp//山泉', // double slash
      '/tmp/山泉/', // trailing slash
      '/tmp/山 泉/适配器', // ASCII whitespace
      '/tmp/山\u3000泉/适配器', // ideographic space
      '/tmp/a;rm', // shell semicolon
      '/tmp/$(id)', // shell subshell
      '/tmp/a|b', // shell pipe
      '/tmp/a&b', // shell ampersand
      '/tmp/a\\b', // backslash
      '/tmp/a\u0000b', // NUL
      '/tmp/a\nb', // LF control
      '/tmp/\u202E适配器', // BiDi RLO
      '/tmp/\u2066适配器', // BiDi LRI
      '/tmp/\u200B适配器', // zero-width space
      '/tmp/\uFEFF适配器', // BOM / zero-width no-break
      '/tmp/\u3164适配器', // Hangul filler
      '/tmp/山泉\uFF0F适配器', // fullwidth slash ／
      '/tmp/山泉\uFF3C适配器', // fullwidth backslash ＼
    ]
    for (const bad of rejectedPaths) {
      expect(isSafeCliAdapterBinPath(bad), `expected reject for ${JSON.stringify(bad)}`).toBe(false)
      expect(validateCliAdapterManifestDraft({ ...validManifest, bin_path: bad })?.field).toBe('bin_path')
    }
  })

  it('INV-V47-TAIL-10: localizes missing-branch and worktree-occupied errors accurately across slices and WorktreeGitHubPanel pre-validation', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    const notFoundMsg = formatBranchSwitchError(
      {
        code: 'not_found',
        message: 'Target branch does not exist.',
        retryable: false,
        recovery_action: { kind: 'none' },
      },
      'qa46-not-present',
    )
    expect(notFoundMsg).toContain('qa46-not-present')
    expect(notFoundMsg).toContain('不存在')

    const occupiedVariants = [
      'Branch is already checked out in another worktree.',
      "fatal: 'main' is already used by worktree at '/repo'",
      "fatal: 'main' is already checked out at '/repo'",
    ]
    for (const msg of occupiedVariants) {
      const formatted = formatBranchSwitchError(
        {
          code: 'conflict',
          message: msg,
          retryable: false,
          recovery_action: { kind: 'none' },
        },
        'main',
      )
      expect(formatted).toContain('工作树')
      expect(formatted).not.toContain('重复请求')
    }

    // Verify worktreeGitHubSlice & gitSearchSlice wire formatBranchSwitchError
    const scopeId = 'ws-tail-10'
    const liveClient = makeLiveClient({
      command: async (req) => {
        if (req.op === 'switch_worktree_branch') {
          throw new ProtocolErrorException({
            code: 'conflict',
            message: 'Branch is already checked out in another worktree.',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        if (req.op === 'switch_git_branch') {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: 'Target branch does not exist.',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        return { op: 'ack' } as unknown as CommandResponse
      },
    })
    useAppStore.setState({ client: liveClient, toasts: [] })

    await useAppStore.getState().switchWorktreeBranch('wt-1', scopeId, 'main')
    const wtToast = useAppStore.getState().toasts.at(-1)?.text ?? ''
    expect(wtToast).toContain('工作树')
    expect(wtToast).not.toContain('重复请求')

    const gitRes = await useAppStore
      .getState()
      .switchGitBranch('sess-10', scopeId, 'qa46-not-present', false)
    expect(gitRes.ok).toBe(false)
    expect(gitRes.errorMessage).toContain('qa46-not-present')
    expect(gitRes.errorMessage).toContain('不存在')

    // WorktreeGitHubPanel pre-validation blocks occupied branch before issuing switch_worktree_branch RPC
    const switchCmdSpy = vi.fn(async () => ({ op: 'ack' }) as unknown as CommandResponse)
    const wtPrimary: WorktreeSummary = {
      worktree_id: 'wt-primary',
      workspace_scope_id: scopeId,
      kind: 'shared_checkout',
      branch_name: 'main',
      display_label: 'main',
      lifecycle: { kind: 'active' },
      head_oid: 'abcdef1234567890',
      active_turn_count: 0,
      destructive_git_blocked: false,
      active_leases: [],
    }
    const wtManaged: WorktreeSummary = {
      worktree_id: 'wt-managed',
      workspace_scope_id: scopeId,
      kind: 'managed_worktree',
      branch_name: 'feat/demo',
      display_label: 'feat/demo',
      lifecycle: { kind: 'active' },
      head_oid: '1234567890abcdef',
      active_turn_count: 0,
      destructive_git_blocked: false,
      active_leases: [],
    }
    useAppStore.setState({
      client: makeLiveClient({
        command: switchCmdSpy,
        query: async (req) => {
          if (req.op === 'list_worktrees') {
            return { op: 'worktree_list', workspace_scope_id: scopeId, worktrees: [wtPrimary, wtManaged] }
          }
          if (req.op === 'resolve_workspace_git_remote') {
            return { op: 'workspace_git_remote', workspace_scope_id: scopeId, remote: null }
          }
          return { op: 'pong' } as unknown as QueryResponse
        },
      }),
      worktreesByScope: { [scopeId]: [wtPrimary, wtManaged] },
    })

    const panel = await mountNode(
      <WorktreeGitHubPanel
        workspace={{
          kind: 'git_repo',
          scope_id: scopeId,
          common_dir_hash: '0'.repeat(64),
          display_name: '/repo',
          branch: 'main',
          dirty_count: 0,
        }}
      />,
    )
    await flushMicrotasks()

    await act(async () => {
      panel.querySelector<HTMLButtonElement>('[data-worktree-switch-trigger="wt-managed"]')?.click()
    })
    const input = panel.querySelector<HTMLInputElement>('[data-worktree-switch-input="wt-managed"]')!
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
    await act(async () => {
      setter.call(input, 'main')
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => {
      panel.querySelector<HTMLButtonElement>('[data-worktree-switch-submit="wt-managed"]')?.click()
    })

    expect(switchCmdSpy).not.toHaveBeenCalled()
    expect(panel.querySelector('[data-worktree-switch-error]')?.textContent).toContain('工作树')
  })

  it('INV-V47-TAIL-11: MarkdownBody safely renders nested <details>/<summary>/<strong> without rehype-raw, blocks all XSS vectors, preserves fenced code & <br> & file:// guards', async () => {
    const md = [
      '<details open ontoggle="alert(1)" class="evil">',
      '<summary onclick="alert(2)"><strong>Outer</strong> <em>Summary</em> <code>ok</code></summary>',
      '',
      '- item one',
      '- item two',
      '',
      '> quoted block',
      '',
      '<details>',
      '<summary>Level 2</summary>',
      '<details>',
      '<summary>Level 3</summary>',
      '<details>',
      '<summary>Level 4</summary>',
      '<details>',
      '<summary>Level 5 beyond max</summary>',
      'Too deep text',
      '</details>',
      '</details>',
      '</details>',
      '</details>',
      '',
      '<script>window.__xss=1</script>',
      '<img src="x" onerror="alert(3)" />',
      '<iframe src="https://evil.example"></iframe>',
      '',
      '[bad](javascript:alert(4))',
      '',
      'Line A<br/>Line B',
      '</details>',
      '',
      '```html',
      '<details open><summary>Fenced literal</summary></details>',
      '```',
      '',
      'Inline `<details><summary>span</summary></details>` stays code.',
      '',
      '[Out](file:///etc/passwd)',
    ].join('\n')

    const onOpenFile = vi.fn()
    const el = await mountNode(
      <MarkdownBody workspaceRootPath="/workspace/repo" onOpenFile={onOpenFile}>
        {md}
      </MarkdownBody>,
    )

    // 1. Nested details up to MAX_DETAILS_DEPTH = 4 (level 5 is NOT rendered as a 5th <details>)
    const detailsEls = el.querySelectorAll('details[data-slot="markdown-details"]')
    expect(detailsEls.length).toBe(4)
    expect(detailsEls[0].hasAttribute('open')).toBe(true)
    expect(detailsEls[0].getAttribute('ontoggle')).toBeNull()
    expect(detailsEls[0].getAttribute('class')).not.toContain('evil')

    // 2. Safe inline strong/em/code & standard Markdown lists/blockquotes inside details
    const summaryEl = detailsEls[0].querySelector('summary[data-slot="markdown-summary"]')!
    expect(summaryEl.getAttribute('onclick')).toBeNull()
    expect(summaryEl.querySelector('strong')?.textContent).toBe('Outer')
    expect(summaryEl.querySelector('em')?.textContent).toBe('Summary')
    expect(summaryEl.querySelector('code')?.textContent).toBe('ok')
    expect(detailsEls[0].querySelectorAll('li').length).toBe(2)
    expect(detailsEls[0].querySelector('blockquote')?.textContent).toContain('quoted block')

    // 3. XSS vectors strictly blocked (0 DOM elements, escaped as plain text; javascript: href stripped)
    expect(el.querySelector('script')).toBeNull()
    expect(el.querySelector('img')).toBeNull()
    expect(el.querySelector('iframe')).toBeNull()
    expect(detailsEls[0].textContent).toContain('<script>window.__xss=1</script>')
    expect(detailsEls[0].textContent).toContain('<img src="x" onerror="alert(3)" />')
    expect(detailsEls[0].textContent).toContain('<iframe src="https://evil.example"></iframe>')
    const badLink = Array.from(el.querySelectorAll('a')).find((a) => a.textContent === 'bad')
    expect(badLink).toBeDefined()
    expect(badLink?.getAttribute('href') ?? '').toBe('')

    // 4. Existing remarkSafeBrTags preserved inside details
    expect(detailsEls[0].querySelectorAll('br').length).toBeGreaterThanOrEqual(1)

    // 5. Fenced code block preserves literal tags
    const codeBlock = el.querySelector('[data-slot="code-block"]')!
    expect(codeBlock.textContent).toContain('<details open><summary>Fenced literal</summary></details>')

    // 6. Existing INV-V45-05 file:// out-of-workspace blocking remains intact
    const outBtn = el.querySelector<HTMLButtonElement>('[data-out-of-workspace-link="/etc/passwd"]')!
    expect(outBtn).not.toBeNull()
    await act(async () => {
      outBtn.click()
    })
    expect(onOpenFile).not.toHaveBeenCalled()
  })

  it('7-locale parity, 0 FORBIDDEN_RE hits, and 0 CJK leaks in Latin locales for all V47-UI-TAIL i18n keys', () => {
    const locales: Record<string, Record<string, Record<string, unknown>>> = {
      en: enLocale as unknown as Record<string, Record<string, unknown>>,
      es: esLocale as unknown as Record<string, Record<string, unknown>>,
      fr: frLocale as unknown as Record<string, Record<string, unknown>>,
      ja: jaLocale as unknown as Record<string, Record<string, unknown>>,
      pt: ptLocale as unknown as Record<string, Record<string, unknown>>,
      'zh-CN': zhCnLocale as unknown as Record<string, Record<string, unknown>>,
      'zh-TW': zhTwLocale as unknown as Record<string, Record<string, unknown>>,
    }
    const latinLocales = new Set(['en', 'es', 'fr', 'pt'])
    const newKeys: Array<[string, string]> = [
      ['composerQueue', 'userStoppedPausedBadge'],
      ['toolCard', 'executionFailed'],
      ['toolCard', 'executionFailedExitCode'],
      ['toolCard', 'commandExecutionFailed'],
      ['hiring', 'prestudyCompletedSummary'],
      ['git', 'branchSwitchNotFound'],
      ['git', 'branchSwitchNotFoundNamed'],
      ['git', 'branchSwitchAlreadyInWorktree'],
      ['git', 'branchSwitchAlreadyInWorktreeNamed'],
    ]

    for (const [lang, data] of Object.entries(locales)) {
      for (const [ns, key] of newKeys) {
        const val = data[ns]?.[key]
        expect(typeof val, `${lang}.${ns}.${key} must be string`).toBe('string')
        const str = val as string
        expect(str.trim().length, `${lang}.${ns}.${key} non-empty`).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(str), `${lang}.${ns}.${key} hit FORBIDDEN_RE: ${str}`).toBe(false)
        if (latinLocales.has(lang)) {
          expect(CJK_RE.test(str), `${lang}.${ns}.${key} leaked CJK: ${str}`).toBe(false)
        }
      }
    }
  })
})
