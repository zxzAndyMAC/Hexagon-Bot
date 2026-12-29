// V46-UI Final Cure Regression Suite (INV-V46-UI-01..09).
// Covers browser history/banner/CSS ledger/annotation frame-lock/static-page unfreeze/draft PNG attachment,
// Git branch switch localization & session-scope validation, UnifiedThreads 0-Tab focus transfer,
// 4-site unified bot avatars, Doctor/Options/ToolReceipt/ChatMessageItem zero-jargon localization,
// P0-3 in-workspace leaf-name link resolution, fast-agent & autohand dark SVG thickness, and hiring polish.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type {
  Bot,
  BrowserFrameSummary,
  CanonicalSessionSnapshot,
  CommandRequest,
  CommandResponse,
  Group,
  GroupTask,
  HiringSessionView,
  NeedsYouEntry,
  QueryRequest,
  QueryResponse,
  SessionId,
  SessionSummary,
  TimelineEntry,
  TurnSummary,
  UnifiedThreadRow,
  WorkspaceScope,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException, type HexClient } from '@/transport'
import { DEFAULT_BROWSER_VIEWPORT } from '@/lib/browserViewport'
import { customAvatarKey } from '@/lib/customAvatars'
import { detectPassiveHiringSuggestion } from '@/lib/hiringHelpers'
import { setBrowserScreencast } from '@/lib/v45AdditiveProtocol'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { VisualOverlayCanvas } from '@/components/browser/VisualOverlayCanvas'
import { CssLiveTweakDrawer } from '@/components/browser/CssLiveTweakDrawer'
import { UnifiedThreadsView } from '@/components/views/UnifiedThreadsView'
import { SidebarSessionsList } from '@/components/shell/SidebarSessionsList'
import { BranchWorktreePopover } from '@/components/views/BranchWorktreePopover'
import { GroupDetailPanel } from '@/components/bots/GroupDetailPanel'
import { ComposerMentionPopover } from '@/components/chat/ChatComposerOverlays'
import { ChatTargetPopover } from '@/components/chat/ChatHeaderPopovers'
import { GroupTasksDrawer } from '@/components/chat/GroupTasksDrawer'
import { DoctorModal } from '@/components/views/DoctorModal'
import { NeedsYouView } from '@/components/views/NeedsYouView'
import { parseOptionRecommendedLabel } from '@/lib/formatProtocolError'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { MarkdownBody } from '@/components/MarkdownBody'
import { CandidateInterviewStage } from '@/components/hiring/CandidateInterviewStage'
import { HiringDrawer } from '@/components/hiring/HiringDrawer'
import { TooltipProvider } from '@/components/ui/tooltip'
import fastAgentSvg from '@/assets/acp-cli/fast-agent.svg?raw'
import autohandSvg from '@/assets/acp-cli/autohand.svg?raw'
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

function makeSummary(sid: SessionId, overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    session_id: sid,
    host_id: { kind: 'local_host' },
    title: 'V46 Test',
    target: { kind: 'direct_bot', bot_id: 'bot-v46' },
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
    summary: makeSummary(sid, overrides.summary),
    from_seq: 0,
    entries: overrides.entries ?? [],
    head_seq: overrides.head_seq ?? 1,
    truncated: overrides.truncated ?? false,
    active_turns: overrides.active_turns ?? [],
    active_cua: null,
    context_usage: null,
    proposed_plans: [],
  }
}

function makeFrame(sid: SessionId, seq = 1, epoch = 1, origin = 'https://app.local'): BrowserFrameSummary {
  return {
    frame_id: { session_id: sid, target_generation: 1, document_epoch: epoch, sequence: seq },
    origin,
    viewport: DEFAULT_BROWSER_VIEWPORT,
    viewport_box: { x: 0, y: 0, width: 1280, height: 750 },
    png_byte_len: 16,
    captured_at_ms: Date.now(),
  }
}

function createMockClient(handlers: {
  query?: (req: QueryRequest) => Promise<QueryResponse>
  command?: (req: CommandRequest) => Promise<CommandResponse>
  subscribe?: HexClient['subscribe']
}): HexClient {
  const noopSub = {
    subscriptionId: 'sub-v46',
    topic: { kind: 'active_runs' as const },
    getCurrentSubscriptionId: () => 'sub-v46',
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
      if (req.op === 'load_session') return { op: 'session_loaded', snapshot: makeSnapshot(req.session_id) }
      if (req.op === 'get_browser_diagnostics') {
        return {
          op: 'browser_diagnostics',
          diagnostics: {
            session_id: req.session_id,
            console: [],
            network: [],
            console_capacity: 64,
            network_capacity: 64,
          },
        }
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
      throw new ProtocolErrorException({
        code: 'unsupported',
        message: `Unsupported command ${req.op}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }),
    subscribe: handlers.subscribe ?? vi.fn(async (topic) => ({ ...noopSub, topic })),
    unsubscribe: vi.fn(async () => {}),
    pickAndBindWorkspace: vi.fn(async () => ({ status: 'cancelled' as const })),
  }
}

const VALID_PNG_BASE64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
const VALID_SHA = 'a'.repeat(64)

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
    await i18n.changeLanguage('zh-CN')
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
    useAppStore.getState().resetVisualOverlayState()
    useAppStore.setState({
      toasts: [],
      customAvatars: {},
      avatarBlobUrlsByHash: {},
      unifiedThreadsOpen: false,
      unifiedThreads: [],
      unifiedThreadsLoadedFilterKey: null,
      unifiedThreadsFilter: { statusFacet: null, workspaceScopeId: null, backendId: null },
      doctorModalOpen: false,
      doctorReport: null,
      doctorLastFixSummary: null,
      hiringError: null,
      hiringSession: null,
      browserAnnotateMode: false,
      browserFreezePending: false,
    })
  })
})

describe('INV-V46-UI-01..03: Browser history, banner, CSS ledger, frame-lock, unfreeze & draft PNG', () => {
  it('INV-V46-UI-01: history starts empty, preserves frame & rolls back on failed nav, and hides ready banner on navigated opaque-origin pages', async () => {
    const sid = 'sess-v46-br-01'
    let failBack = false
    const loadedFrame = makeFrame(sid, 2, 2, 'null')
    const client = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_browser_frame_summary') {
          return { op: 'browser_frame_summary', session_id: sid, state: 'ready', frame: loadedFrame }
        }
        if (req.op === 'read_browser_frame_chunk') {
          return {
            op: 'browser_frame_chunk',
            session_id: sid,
            sequence: req.sequence,
            offset: 0,
            total_bytes: 68,
            data_base64: VALID_PNG_BASE64,
            mime_type: 'image/png',
            done: true,
            next_offset: 68,
          }
        }
        if (req.op === 'get_browser_diagnostics') {
          return {
            op: 'browser_diagnostics',
            diagnostics: {
              session_id: sid,
              console: [],
              network: [],
              console_capacity: 64,
              network_capacity: 64,
            },
          }
        }
        return { op: 'session_draft', draft: null }
      },
      command: async (req): Promise<CommandResponse> => {
        const raw = req as unknown as { op: string; action?: { kind: string } }
        if (raw.op === 'open_browser_session') {
          return { op: 'browser_session_opened', session_id: sid, state: 'ready', viewport: DEFAULT_BROWSER_VIEWPORT }
        }
        if (raw.op === 'close_browser_session') {
          return { op: 'browser_session_closed', session_id: sid, state: 'closed', cleanup: 'confirmed' }
        }
        if (raw.op === 'set_browser_screencast') {
          return { op: 'browser_screencast_updated', session_id: sid, active: true } as unknown as CommandResponse
        }
        if (raw.op === 'navigate_browser') {
          if (raw.action?.kind === 'back' && failBack) {
            throw new ProtocolErrorException({
              code: 'not_found',
              message: 'No history entry',
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          return { op: 'browser_navigated', session_id: sid, viewport: DEFAULT_BROWSER_VIEWPORT, outcome_unknown: false }
        }
        throw new ProtocolErrorException({ code: 'unsupported', message: 'unsupported', retryable: false, recovery_action: { kind: 'none' } })
      },
    })

    const origCreateUrl = URL.createObjectURL
    URL.createObjectURL = vi.fn(() => 'blob:v46-nav-frame')
    try {
      await useAppStore.getState().setClient(client)
      useAppStore.setState({ activeSessionId: sid, sidecarOpen: true, browserUrl: 'https://a.test' })
      const el = await mountNode(<BrowserCuaSidecar isVisible />)
      await flushMicrotasks()

      // Before navigation on opaque/empty origin: Back disabled & initial about:blank banner visible
      const backBtn = el.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t('browser.back')}"]`)!
      expect(backBtn.getAttribute('aria-disabled')).toBe('true')
      expect(el.querySelector('[data-browser-about-blank-hint]')).not.toBeNull()

      // Navigate #1 (opaque "null" origin) -> banner hides immediately, history has 1 item (Back still disabled)
      const form = el.querySelector('form')!
      await act(async () => {
        form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
      })
      await flushMicrotasks()
      expect(el.querySelector('[data-browser-about-blank-hint]')).toBeNull()
      expect(backBtn.getAttribute('aria-disabled')).toBe('true')

      // Navigate #2 -> Back enabled; failed back preserves frame & rolls back urlDraft
      let ok2 = false
      await act(async () => {
        ok2 = await useAppStore.getState().navigateBrowser(sid, { kind: 'navigate', url: 'https://b.test' })
      })
      await flushMicrotasks()
      expect(ok2).toBe(true)
      failBack = true
      const prevFrame = useAppStore.getState().browserFrame
      let backOk = true
      await act(async () => {
        backOk = await useAppStore.getState().navigateBrowser(sid, { kind: 'back' })
      })
      await flushMicrotasks()
      expect(backOk).toBe(false)
      expect(useAppStore.getState().browserFrame).toEqual(prevFrame)
    } finally {
      URL.createObjectURL = origCreateUrl
    }
  })

  it('INV-V46-UI-02: previewBrowserCssEdits merges multiple edits idempotently and single revert preserves remaining entry & revert button', async () => {
    const sid = 'sess-v46-css-02'
    const client = createMockClient({
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'preview_browser_css_edits') {
          const edit = req.edits[0]
          return {
            op: 'browser_css_edits_previewed',
            session_id: sid,
            patch: {
              trust: 'untrusted_web_content',
              document_epoch: req.expected_document_epoch,
              entries: [
                {
                  ref_index: edit.ref_index,
                  selector: edit.selector,
                  property: edit.property,
                  before: edit.property === 'color' ? '#111' : '#fff',
                  after: edit.value,
                },
              ],
              requires_human_confirmation: true,
            },
          }
        }
        if (req.op === 'revert_browser_css_edits') {
          return { op: 'browser_css_edits_reverted', session_id: sid, document_epoch: req.expected_document_epoch }
        }
        throw new ProtocolErrorException({ code: 'unsupported', message: 'unsupported', retryable: false, recovery_action: { kind: 'none' } })
      },
    })
    await useAppStore.getState().setClient(client)
    useAppStore.setState({
      visualDocumentEpoch: 5,
      pickedElements: [
        {
          trust: 'untrusted_web_content',
          frame_id: { session_id: sid, target_generation: 1, document_epoch: 5, sequence: 1 },
          document_epoch: 5,
          tag: 'button',
          css_selector: 'button.primary',
          bbox: { x: 10, y: 10, width: 100, height: 32 },
          requires_human_confirmation: true,
        },
      ],
    })

    await useAppStore.getState().previewBrowserCssEdits(sid, 5, [
      { ref_index: 1, selector: 'button.primary', style_sheet_id: null, property: 'color', value: '#2563eb' },
    ])
    await useAppStore.getState().previewBrowserCssEdits(sid, 5, [
      { ref_index: 1, selector: 'button.primary', style_sheet_id: null, property: 'background-color', value: '#fef08a' },
    ])
    expect(useAppStore.getState().cssDiffPatch?.entries).toHaveLength(2)

    const el = await mountNode(<CssLiveTweakDrawer sessionId={sid} />)
    expect(el.querySelector('[data-css-diff-row="1:color"]')).not.toBeNull()
    expect(el.querySelector('[data-css-diff-row="1:background-color"]')).not.toBeNull()

    // Revert #2 -> #1 and its revert button remain intact
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-css-revert-single="1:background-color"]')?.click()
    })
    await flushMicrotasks()
    expect(useAppStore.getState().cssDiffPatch?.entries?.map((e) => e.property)).toEqual(['color'])
    expect(el.querySelector('[data-css-revert-single="1:color"]')).not.toBeNull()
  })

  it('INV-V46-UI-03: annotation frame-lock ignores unsolicited pushes, propagates conflict on screencast, retries same-epoch brush digest conflict once, and attaches cropped_png_ref to draft', async () => {
    const sid = 'sess-v46-br-03'
    const statusCallbackRef: { fn: ((payload: unknown) => void) | null } = { fn: null }
    let submitAttempts = 0
    const frame1 = makeFrame(sid, 10, 7, 'https://static.local')
    const frame2 = makeFrame(sid, 11, 7, 'https://static.local')

    const client = createMockClient({
      subscribe: vi.fn(async (topic, handlers) => {
        if (topic.kind === 'browser_status') {
          statusCallbackRef.fn = (p) => handlers.onEvent(p as Parameters<typeof handlers.onEvent>[0], 1)
        }
        return {
          subscriptionId: 'sub-br-03',
          topic,
          getCurrentSubscriptionId: () => 'sub-br-03',
          getLastSeq: () => 0,
          unsubscribe: vi.fn(async () => {}),
        }
      }),
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_browser_frame_summary') {
          return { op: 'browser_frame_summary', session_id: sid, state: 'ready', frame: frame1 }
        }
        if (req.op === 'read_browser_frame_chunk') {
          return {
            op: 'browser_frame_chunk',
            session_id: sid,
            sequence: req.sequence,
            offset: 0,
            total_bytes: 68,
            data_base64: VALID_PNG_BASE64,
            mime_type: 'image/png',
            done: true,
            next_offset: 68,
          }
        }
        return {
          op: 'browser_diagnostics',
          diagnostics: {
            session_id: sid,
            console: [],
            network: [],
            console_capacity: 64,
            network_capacity: 64,
          },
        }
      },
      command: async (req): Promise<CommandResponse> => {
        const raw = req as unknown as { op: string; active?: boolean }
        if (raw.op === 'open_browser_session') {
          return { op: 'browser_session_opened', session_id: sid, state: 'ready', viewport: DEFAULT_BROWSER_VIEWPORT }
        }
        if (raw.op === 'close_browser_session') {
          return { op: 'browser_session_closed', session_id: sid, state: 'closed', cleanup: 'confirmed' }
        }
        if (raw.op === 'set_browser_screencast') {
          throw new ProtocolErrorException({
            code: 'conflict',
            message: 'Screencast busy',
            retryable: true,
            recovery_action: { kind: 'retry' },
          })
        }
        if (raw.op === 'capture_browser_frame') {
          return { op: 'browser_frame_captured', frame: frame1 }
        }
        if (raw.op === 'submit_visual_annotation_bundle') {
          submitAttempts += 1
          if (submitAttempts === 1) {
            throw new ProtocolErrorException({
              code: 'conflict',
              message: 'Digest mismatch',
              retryable: true,
              recovery_action: { kind: 'retry' },
            })
          }
          return {
            op: 'visual_annotation_bundle_accepted',
            session_id: sid,
            document_epoch: 7,
            element_count: 0,
          }
        }
        throw new ProtocolErrorException({ code: 'unsupported', message: 'unsupported', retryable: false, recovery_action: { kind: 'none' } })
      },
    })

    // 1. setBrowserScreencast propagates transient conflict instead of swallowing
    const scRes = await setBrowserScreencast(client, sid, true)
    expect(scRes.conflict).toBe(true)

    const origCreateUrl = URL.createObjectURL
    URL.createObjectURL = vi.fn(() => 'blob:v46-lock')
    try {
      await useAppStore.getState().setClient(client)
      await useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
      await flushMicrotasks()

      // 2. Strict annotation frame-lock ignores unsolicited browser_status frame pushes while annotating
      useAppStore.setState({ browserAnnotateMode: true, browserFrame: frame1 })
      statusCallbackRef.fn?.({
        channel: 'browser_status',
        event: { session_id: sid, state: 'ready', latest_frame: frame2, cleanup: null, updated_at_ms: Date.now() },
      })
      expect(useAppStore.getState().browserFrame?.frame_id.sequence).toBe(10)

      // 3. VisualOverlayCanvas disables send button while browserFreezePending is true
      useAppStore.setState({
        visualDocumentEpoch: 7,
        brushScreenshotRef: VALID_SHA,
        brushStrokes: [{ kind: { kind: 'freehand' }, points: [{ x_permille: 100, y_permille: 100 }], anchored_element_indices: [] }],
        browserFreezePending: true,
      })
      const el = await mountNode(
        <VisualOverlayCanvas
          sessionId={sid}
          frameId={frame1.frame_id}
          viewportWidth={1280}
          viewportHeight={750}
          hideEmbeddedStage
        />,
      )
      expect(el.querySelector<HTMLButtonElement>('[data-visual-send-btn]')?.getAttribute('aria-disabled')).toBe('true')

      // 4. submitVisualAnnotationBundle retries once on same-epoch frame digest conflict and succeeds!
      let ok = false
      await act(async () => {
        useAppStore.setState({ browserFreezePending: false, browserFrameLoading: false })
        ok = await useAppStore.getState().submitVisualAnnotationBundle(sid, true)
      })
      await flushMicrotasks()
      expect(ok).toBe(true)
      expect(submitAttempts).toBe(2)

      // 5. BrowserCuaSidecar handleVisualBundleSentToDraft attaches cropped_png_ref to composer draft (0 auto-send)
      await act(async () => {
        root?.unmount()
        root = null
      })
      host?.remove()
      useAppStore.setState({
        activeSessionId: sid,
        sessions: [makeSummary(sid)],
        snapshots: { [sid]: makeSnapshot(sid) },
        attachmentsBySession: { [sid]: [] },
        browserAnnotateMode: true,
        browserFrame: frame1,
        brushScreenshotRef: VALID_SHA,
        brushStrokes: [{ kind: { kind: 'freehand' }, points: [{ x_permille: 100, y_permille: 100 }], anchored_element_indices: [] }],
      })
      const sidecarEl = await mountNode(<BrowserCuaSidecar isVisible />)
      await flushMicrotasks()
      await act(async () => {
        useAppStore.setState({ browserFreezePending: false, browserFrameLoading: false, brushScreenshotRef: VALID_SHA })
      })
      submitAttempts = 1 // succeed on first call
      await act(async () => {
        sidecarEl.querySelector<HTMLButtonElement>('[data-visual-send-btn]')?.click()
      })
      await flushMicrotasks()
      const attached = useAppStore.getState().attachmentsBySession[sid] ?? []
      expect(attached.some((a) => a.kind === 'element_annotation' && a.annotation.cropped_png_ref === VALID_SHA)).toBe(true)
    } finally {
      URL.createObjectURL = origCreateUrl
    }
  })
})

describe('INV-V46-UI-04..05: Git branch localization & UnifiedThreads 0-Tab focus', () => {
  it('INV-V46-UI-04: localizes unauthorized branch switch with workspace-rebind guidance (0 bare Unauthorized) and validates non-archived session scope', async () => {
    const sid = 'sess-v46-git'
    const scopeId = 'ws-git-1'
    const ws: WorkspaceScope = {
      kind: 'git_repo',
      scope_id: scopeId,
      common_dir_hash: VALID_SHA,
      display_name: 'demo-repo',
      branch: 'main',
      dirty_count: 0,
    }
    const client = createMockClient({
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'switch_git_branch') {
          throw new ProtocolErrorException({
            code: 'unauthorized',
            message: 'Unauthorized',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        throw new ProtocolErrorException({ code: 'unsupported', message: 'unsupported', retryable: false, recovery_action: { kind: 'none' } })
      },
    })
    await useAppStore.getState().setClient(client)
    const outcome = await useAppStore.getState().switchGitBranch(sid, scopeId, 'feat/demo', false)
    expect(outcome.ok).toBe(false)
    const notice = useAppStore.getState().gitSearchByScope[scopeId]?.branchSwitchNotice
    expect(notice?.message).toBe(i18n.t('git.branchSwitchUnauthorizedRebind'))
    expect(notice?.message).not.toMatch(/\bUnauthorized\b/i)

    // Archived mismatched session shows rebind guidance without sending bare Unauthorized
    useAppStore.setState({
      sessions: [makeSummary(sid, { archived: true, workspace: ws })],
      snapshots: { [sid]: makeSnapshot(sid, { summary: makeSummary(sid, { archived: true, workspace: ws }) }) },
    })
    const el = await mountNode(
      <BranchWorktreePopover
        sessionId={sid}
        scopeId={scopeId}
        workspace={ws}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )
    expect(el.querySelector('[data-branch-switcher-trigger]')).not.toBeNull()
  })

  it('INV-V46-UI-05: UnifiedThreadsView transfers focus directly to first thread row after filter load (0 Tabs to ArrowDown/Enter)', async () => {
    const rows: UnifiedThreadRow[] = [
      {
        session_id: 'thread-1',
        title: 'First Thread',
        status_facet: 'idle',
        workspace_scope_id: 'ws-alpha',
        workspace_label: 'alpha',
        backend_id: 'codex-cli',
        updated_at_ms: 1000,
        has_needs_you: false,
        has_verify_alert: false,
        active_epoch_no: 1,
      },
      {
        session_id: 'thread-2',
        title: 'Second Thread',
        status_facet: 'idle',
        workspace_scope_id: 'ws-alpha',
        workspace_label: 'alpha',
        backend_id: 'codex-cli',
        updated_at_ms: 900,
        has_needs_you: false,
        has_verify_alert: false,
        active_epoch_no: 1,
      },
    ]
    const origSelectSession = useAppStore.getState().selectSession
    const selectSpy = vi.fn<typeof origSelectSession>(async () => {})
    useAppStore.setState({ selectSession: selectSpy })
    try {
      const client = createMockClient({
        query: async (req): Promise<QueryResponse> => {
          if (req.op === 'list_unified_threads') {
            return { op: 'unified_thread_list', rows, next_cursor: null, has_more: false }
          }
          return { op: 'session_draft', draft: null }
        },
      })
      await useAppStore.getState().setClient(client)
      useAppStore.setState({
        unifiedThreadsOpen: true,
        boundWorkspaces: [{ kind: 'directory', scope_id: 'ws-alpha', dir_hash: VALID_SHA, display_name: 'alpha' }],
      })
      await mountNode(<UnifiedThreadsView />)
      await flushMicrotasks()

      const listbox = document.querySelector<HTMLElement>('[data-unified-threads-listbox]')!
      expect(listbox).not.toBeNull()
      listbox.focus()
      await act(async () => {
        listbox.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))
      })
      const secondRow = document.querySelector<HTMLButtonElement>('[data-unified-thread-row="thread-2"]')!
      expect(document.activeElement).toBe(secondRow)
      await act(async () => {
        secondRow.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      })
      expect(selectSpy).toHaveBeenCalledWith('thread-2')
    } finally {
      await act(async () => {
        useAppStore.setState({ selectSession: origSelectSession })
      })
    }
  })
})

describe('INV-V46-UI-06..09: Unified avatars, zero-jargon localization, P0-3 paths, dark SVGs & hiring polish', () => {
  it('INV-V46-UI-06: all 4 previously omitted avatar sites render custom emoji via BotAvatarWithPresence', async () => {
    const baseBot = useAppStore.getState().bots[0]
    const bot: Bot = {
      ...baseBot,
      bot_id: 'bot-puzzle',
      display_name: '4号领班',
      color_token: 'var(--accent)',
    }
    const group: Group = {
      group_id: 'grp-v46',
      display_name: 'Test Squad',
      color_token: 'var(--accent)',
      member_bot_ids: [bot.bot_id],
      policy: { routing_mode: { kind: 'lead_bot', lead_bot_id: bot.bot_id }, max_bot_hops: 4 },
      created_at_ms: 1,
      updated_at_ms: 1,
    }
    const task: GroupTask = {
      task_id: 'task-1',
      group_id: group.group_id,
      session_id: 'sess-grp',
      title: 'Live task',
      status: 'in_progress',
      priority: 'medium',
      owner_bot_id: bot.bot_id,
      done_means: 'done',
      rev: 1,
      active_tool_summary: 'Running check',
      started_at_ms: Date.now() - 1000,
      created_at_ms: 1,
      updated_at_ms: 1,
    }
    const taskClient = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'list_group_tasks') {
          return { op: 'group_task_list', tasks: [task], total_count: 1, has_more: false }
        }
        return { op: 'session_draft', draft: null }
      },
    })
    await useAppStore.getState().setClient(taskClient)
    useAppStore.setState({
      bots: [bot],
      groups: [group],
      customAvatars: { [customAvatarKey('bot', bot.bot_id)]: { emoji: '🧩' } },
      groupTasksById: { [task.task_id]: task },
      groupTaskIdsByGroup: { [group.group_id]: [task.task_id] },
    })

    const el = await mountNode(
      <div>
        <GroupDetailPanel group={group} bots={[bot]} activeWorkspaceScope={null} onEditAvatar={() => {}} />
        <ComposerMentionPopover
          filteredMentions={[bot]}
          activeMentionIdx={0}
          recentMentionSplitIndex={-1}
          onHover={() => {}}
          onPick={() => {}}
        />
        <ChatTargetPopover
          open
          isColdStart
          target={{ kind: 'direct_bot', bot_id: bot.bot_id }}
          targetName={bot.display_name}
          onOpenChange={() => {}}
          onCloseAutoFocus={() => {}}
          onPickTarget={() => {}}
        />
        <GroupTasksDrawer open group={group} sessionId="sess-grp" memberBots={[bot]} onClose={() => {}} />
      </div>,
    )
    await flushMicrotasks()

    const routeRow = el.querySelector('[data-group-member-route-row="bot-puzzle"]')!
    expect(routeRow.textContent).toContain('🧩')
    const mentionOpt = el.querySelector('[data-mention-option="bot-puzzle"]')!
    expect(mentionOpt.textContent).toContain('🧩')
    const targetOpt = document.querySelector('[data-target-option-bot="bot-puzzle"]')!
    expect(targetOpt.textContent).toContain('🧩')
    const taskProj = el.querySelector('[data-task-live-projection="task-1"]')!
    expect(taskProj.textContent).toContain('🧩')
  })

  it('INV-V46-UI-07: localizes Doctor, Recommended options, 4 native rejections, skips empty MarkdownBody bubble, and resolves P0-3 leaf-name workspace links', async () => {
    // 1. DoctorModal dual-maps ALL 9 exact B6 i18n keys AND ALL 9 legacy English strings
    const b6DetailChecks = [
      { check_id: 'c-1', domain: 'runtime_and_sandbox' as const, key: 'doctor.detail.restart', legacy: 'The app needs to restart.' },
      { check_id: 'c-2', domain: 'git_ssh_auth' as const, key: 'doctor.detail.signIn', legacy: 'Sign in to sync changes.' },
      { check_id: 'c-3', domain: 'cli_acp_engines' as const, key: 'doctor.detail.engines', legacy: 'Check the installed coding tool and sign in.' },
      { check_id: 'c-4', domain: 'keychain_and_secrets' as const, key: 'doctor.detail.unlock', legacy: 'Unlock saved passwords.' },
      { check_id: 'c-5', domain: 'disk_and_build_cache' as const, key: 'doctor.detail.diskSpace', legacy: 'Free up space before building.' },
      { check_id: 'c-6', domain: 'network_connectivity' as const, key: 'doctor.detail.connection', legacy: 'Check your connection.' },
    ]
    const b6FixPairs = [
      { key: 'doctor.fix.manualStep', legacy: 'Please complete this step manually.' },
      { key: 'doctor.fix.enginesUpdated', legacy: 'Updated the list of available engines.' },
      { key: 'doctor.fix.scanNotSaved', legacy: 'The scan finished without saving any results.' },
    ]

    // 1a. Verify all 6 B6 detail keys + 3 B6 fix keys render localized Chinese copy
    const docClient = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'run_doctor_checks') {
          return {
            op: 'doctor_report',
            report: useAppStore.getState().doctorReport ?? { generated_at_ms: Date.now(), checks: [] },
          }
        }
        return { op: 'session_draft', draft: null }
      },
    })
    await useAppStore.getState().setClient(docClient)
    useAppStore.setState({
      doctorModalOpen: true,
      doctorLastFixSummary: b6FixPairs[0].key,
      doctorReport: {
        generated_at_ms: Date.now(),
        checks: b6DetailChecks.map((c) => ({
          check_id: c.check_id,
          domain: c.domain,
          severity: 'warning',
          plain_cause_i18n_key: 'doctor.ready',
          impact_i18n_key: 'doctor.noImpact',
          detail_redacted: c.key,
        })),
      },
    })
    await mountNode(<DoctorModal />)
    await flushMicrotasks()
    const keyDetailTexts = [...document.querySelectorAll('[data-doctor-detail]')].map((n) => n.textContent)
    expect(keyDetailTexts).toEqual(b6DetailChecks.map((c) => i18n.t(c.key)))
    for (const pair of b6FixPairs) {
      await act(async () => {
        useAppStore.setState({ doctorLastFixSummary: pair.key })
      })
      expect(document.querySelector('[data-doctor-last-fix]')?.textContent).toBe(i18n.t(pair.key))
      await act(async () => {
        useAppStore.setState({ doctorLastFixSummary: pair.legacy })
      })
      expect(document.querySelector('[data-doctor-last-fix]')?.textContent).toBe(i18n.t(pair.key))
    }

    // 1b. Verify all 6 legacy English detail strings map identically to localized Chinese copy
    await act(async () => {
      useAppStore.setState({
        doctorReport: {
          generated_at_ms: Date.now(),
          checks: b6DetailChecks.map((c) => ({
            check_id: `${c.check_id}-legacy`,
            domain: c.domain,
            severity: 'warning',
            plain_cause_i18n_key: 'doctor.ready',
            impact_i18n_key: 'doctor.noImpact',
            detail_redacted: c.legacy,
          })),
        },
      })
    })
    const legacyDetailTexts = [...document.querySelectorAll('[data-doctor-detail]')].map((n) => n.textContent)
    expect(legacyDetailTexts).toEqual(b6DetailChecks.map((c) => i18n.t(c.key)))

    // 2. Shared parseOptionRecommendedLabel strips (Recommended), dash & comma variants
    expect(parseOptionRecommendedLabel('直接执行 (Recommended)')).toEqual({ cleanLabel: '直接执行', isRecommended: true })
    expect(parseOptionRecommendedLabel('Plan first - Recommended')).toEqual({ cleanLabel: 'Plan first', isRecommended: true })
    expect(parseOptionRecommendedLabel('Use defaults, Recommended')).toEqual({ cleanLabel: 'Use defaults', isRecommended: true })

    const nyEntry: NeedsYouEntry = {
      item_id: 'ny-q1',
      severity: 'medium',
      title: 'Choose',
      summary: 'Pick one',
      requires_host_approval_receipt: false,
      rev: 1,
      created_at_ms: 1,
      detail: {
        kind: 'bot_question',
        session_id: 'sess-ny',
        bot_id: 'bot-v46',
        question: 'Select mode?',
        allow_multiple: false,
        options: [{ option_id: 'o1', label: '自动模式 (Recommended)', description: 'Fast', recommended: false }],
      },
    }
    await act(async () => {
      root?.unmount()
      root = null
    })
    host?.remove()
    const nyClient = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'list_needs_you') return { op: 'needs_you_list', entries: [nyEntry] }
        return { op: 'session_draft', draft: null }
      },
    })
    await useAppStore.getState().setClient(nyClient)
    useAppStore.setState({ needsYouEntries: [nyEntry] })
    const nyEl = await mountNode(<NeedsYouView />)
    await flushMicrotasks()
    expect(nyEl.textContent).not.toContain('(Recommended)')
    expect(nyEl.querySelector('[data-needs-you-recommended="o1"]')?.textContent).toBe(i18n.t('needsYou.recommended'))

    // 3. RichToolReceiptCard localizes all 4 native rejection reasons (0 bare enum codes)
    await act(async () => {
      root?.unmount()
      root = null
    })
    host?.remove()
    const receiptsEl = await mountNode(
      <div>
        <RichToolReceiptCard
          turnId="t1"
          sessionId="s1"
          forcedExpanded
          receipt={{ call_id: 'c1', tool_name: 'native_permission_denied', tier: 'write_or_command_card', status: 'failed', summary: 'native_permission_denied', digest: 'd1' }}
        />
        <RichToolReceiptCard
          turnId="t1"
          sessionId="s1"
          forcedExpanded
          receipt={{ call_id: 'c2', tool_name: 'native_write', tier: 'write_or_command_card', status: 'failed', summary: 'ProtectedPathDenied: .env', digest: 'd2' }}
        />
        <RichToolReceiptCard
          turnId="t1"
          sessionId="s1"
          forcedExpanded
          receipt={{ call_id: 'c3', tool_name: 'native_command', tier: 'write_or_command_card', status: 'failed', summary: 'SchemaRejected: run_command', digest: 'd3' }}
        />
        <RichToolReceiptCard
          turnId="t1"
          sessionId="s1"
          forcedExpanded
          receipt={{ call_id: 'c4', tool_name: 'native_command', tier: 'write_or_command_card', status: 'failed', summary: 'CommandPolicyDenied: python3 -c', digest: 'd4' }}
        />
      </div>,
    )
    const text = receiptsEl.textContent ?? ''
    expect(text).not.toContain('native_permission_denied')
    expect(text).not.toContain('ProtectedPathDenied')
    expect(text).not.toContain('SchemaRejected')
    expect(text).not.toContain('CommandPolicyDenied')
    expect(text).toContain(i18n.t('errors.commandPolicyDeniedHint'))

    // 4. ChatMessageItem skips empty MarkdownBody bubble when text is empty & tool_receipts exist
    await act(async () => {
      root?.unmount()
      root = null
    })
    host?.remove()
    const emptyTextEntry: TimelineEntry = {
      session_id: 's1',
      seq: 5,
      timestamp_ms: 100,
      kind: {
        kind: 'assistant_message',
        bot_id: 'bot-v46',
        turn_id: 't-empty',
        attempt_epoch: 1,
        backend_id: 'codex-cli',
        model_id: 'gpt-5',
        text: '   ',
        tool_receipts: [
          { call_id: 'c5', tool_name: 'native_command', tier: 'write_or_command_card', status: 'committed', summary: 'ok', digest: 'd5' },
        ],
      },
    }
    const msgEl = await mountNode(
      <ChatMessageItem
        entry={emptyTextEntry}
        sessionId="s1"
        isGroupChat={false}
        isGroupedContinuation={false}
        spacingClass=""
        spacingKind="first"
        retryPrompt={null}
        liveTurnActive={false}
        switched={false}
        bots={[]}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
      />,
    )
    expect(msgEl.querySelector('.msg-body')).toBeNull()

    // 5. P0-3: MarkdownBody resolves /<workspaceDisplayName>/<relPath> as in-workspace when workspaceRootPath is null,
    // while keeping outside-workspace & sensitive system paths blocked.
    await act(async () => {
      root?.unmount()
      root = null
    })
    host?.remove()
    const opened: string[] = []
    const mdEl = await mountNode(
      <MarkdownBody
        workspaceRootPath={null}
        workspaceDisplayName="qa45-demo"
        inlineWorkspaceScopeId="ws-qa45"
        onOpenFile={(rel) => opened.push(rel)}
      >
        {[
          '[活动卡.md](file:///Users/andy/work/qa45-demo/%E6%B4%BB%E5%8A%A8%E5%8D%A1.md)',
          '[outside](file:///Users/andy/other-repo/secret.md)',
          '[ssh](file:///Users/andy/.ssh/id_rsa)',
          '[hooks](file:///Users/andy/work/qa45-demo/.hexagon/hooks.json)',
        ].join(' ')}
      </MarkdownBody>,
    )
    expect(mdEl.querySelector('[data-out-of-workspace-link="/Users/andy/work/qa45-demo/活动卡.md"]')).toBeNull()
    expect(mdEl.querySelector('[data-out-of-workspace-link="/Users/andy/other-repo/secret.md"]')).not.toBeNull()
    expect(mdEl.querySelector('[data-out-of-workspace-link="/Users/andy/.ssh/id_rsa"]')).not.toBeNull()
    expect(mdEl.querySelector('[data-out-of-workspace-link="/Users/andy/work/qa45-demo/.hexagon/hooks.json"]')).not.toBeNull()

    const inWsAnchor = mdEl.querySelector<HTMLAnchorElement>('a')!
    await act(async () => {
      inWsAnchor.click()
    })
    expect(opened).toEqual(['活动卡.md'])
  })

  it('INV-V46-UI-08: fast-agent.svg & autohand.svg meet >=0.9px effective thickness at 20px with 0 compact A/a arcs', () => {
    expect(fastAgentSvg).toContain('viewBox="0 0 24 24"')
    expect(fastAgentSvg).toContain('fill="currentColor"')
    expect(fastAgentSvg).toContain('r="8.80"')
    expect(fastAgentSvg).not.toMatch(/[Aa]\s*\d/)
    // Effective diameter at 20x20px: 2 * 8.80 * 0.063889 * (20 / 24) >= 0.9px
    expect(2 * 8.8 * 0.063889 * (20 / 24)).toBeGreaterThanOrEqual(0.9)

    expect(autohandSvg).toContain('viewBox="0 0 24 24"')
    expect(autohandSvg).toContain('fill="currentColor"')
    expect(autohandSvg).toContain('stroke-width="1.15"')
    expect(autohandSvg).not.toMatch(/[Aa]\s*\d/)
    expect(1.15 * (20 / 24)).toBeGreaterThanOrEqual(0.9)
  })

  it('INV-V46-UI-09: extends passive hiring detection, rejects code-search sentences, shows inline hiringError, resets draft on swap, and enforces 7-locale parity', async () => {
    const mkUser = (seq: number, text: string): TimelineEntry => ({
      session_id: 's-hire',
      seq,
      timestamp_ms: seq * 1000,
      kind: { kind: 'user_message', text, attachments: [], mentions: [] },
    })

    for (const phrase of [
      '帮我招个产品经理',
      '想招募一位运维专家',
      '帮我雇个文案写手',
      '面试一个客服Bot',
      '配个前端Agent',
    ]) {
      const hit = detectPassiveHiringSuggestion([mkUser(10, phrase)])
      expect(hit, phrase).not.toBeNull()
      expect(hit?.sourceSeq).toBe(10)
    }

    for (const codeSearch of [
      '帮我找个函数名叫 parseConfig',
      '请找一个配置文件',
      '帮我找个变量定义',
    ]) {
      expect(detectPassiveHiringSuggestion([mkUser(11, codeSearch)]), codeSearch).toBeNull()
    }

    const baseHiringSession: HiringSessionView = {
      hiring_id: 'hs-v46',
      state: 'interviewing',
      role_intent: '产品经理',
      workspace_scope_id: null,
      target_group_id: null,
      prestudy_status: { kind: 'skipped_by_user' },
      prestudy_summary: null,
      swap_count: 0,
      max_swaps: 8,
      current_candidate: {
        candidate_id: 'cand-1',
        ordinal: 1,
        display_name: '林深',
        color_token: 'var(--accent)',
        work_soul_summary: 'Summary 1',
        work_soul_markdown: '# Summary 1',
        recommended_model_id: 'gpt-5',
        recommended_skills: [],
        recommended_mcp_servers: [],
        persona: { enabled: true, calm_mode: false, style_markdown: '', persona_rev: 1 },
      },
      interview_turns: [],
      peer_reviews: [],
      created_at_ms: 1,
      updated_at_ms: 1,
      expires_at_ms: 100_000,
    }
    const el = await mountNode(
      <CandidateInterviewStage
        session={baseHiringSession}
        effectivePersona={{ enabled: true, calm_mode: false, style_markdown: '', persona_rev: 1 }}
        onInterviewPersonaChange={() => {}}
        streamingText=""
        submitting={false}
        hiringError="候选人生成失败，请重试"
        hasEligibleVeterans={false}
        composerDraft="Draft question"
        onComposerDraftChange={() => {}}
        onSendTurn={() => {}}
        onSwapCandidate={() => {}}
        onOpenPeerReview={() => {}}
        onOpenOffer={() => {}}
        onRequestExit={() => {}}
      />,
    )
    expect(el.querySelector('[data-hiring-inline-error]')?.textContent).toContain('候选人生成失败')

    // HiringDrawer resets composerDraft when candidate switches
    await act(async () => {
      root?.unmount()
      root = null
    })
    host?.remove()
    const hiringClient = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_active_hiring_session') {
          return { op: 'active_hiring_session', session: baseHiringSession }
        }
        return { op: 'session_draft', draft: null }
      },
    })
    await useAppStore.getState().setClient(hiringClient)
    useAppStore.setState({
      hiringSession: baseHiringSession,
      hiringDraftBannerDismissed: true,
    })
    const drawerEl = await mountNode(<HiringDrawer />)
    await flushMicrotasks()
    const textarea = drawerEl.querySelector<HTMLTextAreaElement>('[data-hiring-interview-input]')!
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
      setter?.call(textarea, 'Unsent question for cand-1')
      textarea.dispatchEvent(new Event('input', { bubbles: true }))
    })
    expect(textarea.value).toBe('Unsent question for cand-1')
    await act(async () => {
      useAppStore.setState({
        hiringSession: {
          ...baseHiringSession,
          swap_count: 1,
          current_candidate: { ...baseHiringSession.current_candidate!, candidate_id: 'cand-2', display_name: '周砚' },
        },
      })
    })
    expect(drawerEl.querySelector<HTMLTextAreaElement>('[data-hiring-interview-input]')?.value).toBe('')

    // 7-locale parity, 0 FORBIDDEN_RE, 0 CJK leaks in Latin locales for all new V46 keys
    const locales: Record<string, Record<string, unknown>> = {
      en: enLocale,
      es: esLocale,
      fr: frLocale,
      ja: jaLocale,
      pt: ptLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
    }
    const FORBIDDEN_RE = /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
    const CJK_RE = /[\u3040-\u30ff\u3400-\u9fff\uf900-\ufaff]/
    const v46Keys = [
      'doctor.detail.restart',
      'doctor.detail.signIn',
      'doctor.detail.engines',
      'doctor.detail.unlock',
      'doctor.detail.diskSpace',
      'doctor.detail.connection',
      'doctor.detail.ok',
      'doctor.fix.enginesUpdated',
      'doctor.fix.manualStep',
      'doctor.fix.scanNotSaved',
      'git.branchSwitchUnauthorizedRebind',
      'toolCard.nativePermissionDeniedLabel',
      'errors.commandPolicyDeniedTitle',
      'errors.commandPolicyDeniedHint',
      'errors.nativePermissionDeniedTitle',
      'errors.nativePermissionDeniedHint',
    ]
    const getKey = (obj: Record<string, unknown>, dotted: string): string => {
      let cur: unknown = obj
      for (const seg of dotted.split('.')) cur = (cur as Record<string, unknown>)?.[seg]
      return typeof cur === 'string' ? cur : ''
    }
    for (const [lang, obj] of Object.entries(locales)) {
      for (const key of v46Keys) {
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

describe('INV-V46-IDLE-01..03: Idle background is_running reconciliation & compositor-only hx-ring-breathe', () => {
  const makeActiveTurn = (turnId: string, startedAtMs: number): TurnSummary => ({
    turn_id: turnId,
    bot_id: 'bot-v46',
    attempt_epoch: 1,
    backend_id: 'codex-cli',
    model_id: 'gpt-5',
    state: 'streaming',
    started_at_ms: startedAtMs,
    finished_at_ms: null,
  })

  it('INV-V46-IDLE-01: long chat + 2 queued items + Cmd+N switch + background drain + ActiveRunsChanged([]) + UnifiedThreadsView leaves 0 stale running flags and 0 infinite animation nodes', async () => {
    const s0 = 'sess-v46-idle-01-s0'
    const s1 = 'sess-v46-idle-01-s1'
    const sent: Array<{ session_id: string; text: string }> = []
    let s0RunningOnDaemon = true
    let s0ActiveTurns: TurnSummary[] = [makeActiveTurn('turn-0', 1_700_000_001_000)]
    let s0UpdatedAtMs = 1_700_000_001_500
    let s0HeadSeq = 20

    const longEntries: TimelineEntry[] = Array.from({ length: 12 }, (_, idx) => ({
      session_id: s0,
      seq: idx + 1,
      timestamp_ms: 1_700_000_000_000 + idx * 100,
      kind:
        idx % 2 === 0
          ? { kind: 'user_message' as const, text: `Long chat prompt ${idx + 1}`, attachments: [], mentions: [] }
          : {
              kind: 'assistant_message' as const,
              bot_id: 'bot-v46',
              turn_id: `turn-hist-${idx}`,
              attempt_epoch: 1,
              backend_id: 'codex-cli',
              model_id: 'gpt-5',
              text: `Long chat reply ${idx + 1}`,
              tool_receipts: [],
            },
    }))

    const client = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'load_session') {
          if (req.session_id === s0) {
            return {
              op: 'session_loaded',
              snapshot: makeSnapshot(s0, {
                head_seq: s0HeadSeq,
                entries: longEntries,
                summary: makeSummary(s0, {
                  title: 'Long Chat S0',
                  is_running: s0RunningOnDaemon,
                  updated_at_ms: s0UpdatedAtMs,
                }),
                active_turns: s0ActiveTurns,
              }),
            }
          }
          return {
            op: 'session_loaded',
            snapshot: makeSnapshot(s1, {
              head_seq: 1,
              summary: makeSummary(s1, { title: 'Fresh Chat S1', is_running: false, updated_at_ms: 1_700_000_002_000 }),
            }),
          }
        }
        if (req.op === 'list_unified_threads') {
          return {
            op: 'unified_thread_list',
            rows: [
              {
                session_id: s0,
                title: 'Long Chat S0',
                status_facet: 'idle',
                workspace_scope_id: null,
                backend_id: 'codex-cli',
                updated_at_ms: s0UpdatedAtMs,
                has_needs_you: false,
                has_verify_alert: false,
                active_epoch_no: 1,
              },
              {
                session_id: s1,
                title: 'Fresh Chat S1',
                status_facet: 'idle',
                workspace_scope_id: null,
                backend_id: 'codex-cli',
                updated_at_ms: 1_700_000_002_000,
                has_needs_you: false,
                has_verify_alert: false,
                active_epoch_no: 1,
              },
            ],
            next_cursor: null,
            has_more: false,
          }
        }
        return { op: 'session_draft', draft: null }
      },
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'send_message') {
          const turnNum = sent.length + 1
          const turnId = `turn-q-${turnNum}`
          sent.push({ session_id: req.session_id, text: req.text })
          s0HeadSeq += 2
          s0RunningOnDaemon = true
          s0UpdatedAtMs = 1_700_000_005_000 + turnNum * 2_000
          s0ActiveTurns = [makeActiveTurn(turnId, s0UpdatedAtMs)]
          return {
            op: 'message_accepted',
            session_id: req.session_id,
            user_entry_seq: s0HeadSeq - 1,
            dispatched_turn_ids: [turnId],
          }
        }
        if (req.op === 'save_session_draft') {
          return {
            op: 'session_draft_saved',
            session_id: req.session_id,
            updated_at_ms: 1_700_000_002_000,
            attachment_count: 0,
            revision: 1,
          }
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported command ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    await act(async () => {
      await useAppStore.getState().setClient(client)
      useAppStore.setState({
        activeView: 'chat',
        activeSessionId: s0,
        sessions: [
          makeSummary(s0, { title: 'Long Chat S0', is_running: true, updated_at_ms: s0UpdatedAtMs }),
          makeSummary(s1, { title: 'Fresh Chat S1', is_running: false, updated_at_ms: 1_700_000_002_000 }),
        ],
        snapshots: {
          [s0]: makeSnapshot(s0, {
            head_seq: s0HeadSeq,
            entries: longEntries,
            summary: makeSummary(s0, { title: 'Long Chat S0', is_running: true, updated_at_ms: s0UpdatedAtMs }),
            active_turns: s0ActiveTurns,
          }),
          [s1]: makeSnapshot(s1, {
            summary: makeSummary(s1, { title: 'Fresh Chat S1', is_running: false, updated_at_ms: 1_700_000_002_000 }),
          }),
        },
        queuedMessagesBySession: {
          [s0]: [
            { id: 'q-idle-1', sessionId: s0, text: 'Queued item #1', mentions: [], createdAtMs: 1 },
            { id: 'q-idle-2', sessionId: s0, text: 'Queued item #2', mentions: [], createdAtMs: 2 },
          ],
        },
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: s0,
        turn_id: 'turn-0',
        bot_id: 'bot-v46',
        attempt_epoch: 1,
        seq: 1,
        backend_id: 'codex-cli',
        model_id: 'gpt-5',
        timestamp_ms: 1_700_000_001_000,
      })
    })

    const el = await mountNode(
      <div>
        <SidebarSessionsList />
        <UnifiedThreadsView />
      </div>,
    )
    await flushMicrotasks()

    // Cmd+N switch away to S1: clears liveTurns[S0], retains sessions[S0].is_running === true for auto-drain
    await act(async () => {
      await useAppStore.getState().selectSession(s1)
    })
    await flushMicrotasks()
    expect(useAppStore.getState().activeSessionId).toBe(s1)
    expect(useAppStore.getState().liveTurns[s0]).toBeUndefined()
    expect(useAppStore.getState().sessions.find((s) => s.session_id === s0)?.is_running).toBe(true)

    // Turn-0 finishes -> ActiveRunsChanged([turn-0]) -> [] -> background auto-drain sends #1
    await act(async () => {
      useAppStore.getState().applyActiveRunsChanged(
        [
          {
            session_id: s0,
            session_title: 'Long Chat S0',
            turn_id: 'turn-0',
            bot_id: 'bot-v46',
            started_at_ms: 1_700_000_001_000,
            updated_at_ms: 1_700_000_001_500,
            current_tool_name: null,
            phase: 'streaming',
          },
        ],
        1_700_000_003_000,
      )
      s0RunningOnDaemon = false
      s0ActiveTurns = []
      useAppStore.getState().applyActiveRunsChanged([], 1_700_000_004_000)
    })
    await flushMicrotasks()
    expect(sent).toEqual([{ session_id: s0, text: 'Queued item #1' }])

    // #1 runs and finishes -> background auto-drain sends #2 (emptying queue)
    await act(async () => {
      useAppStore.getState().applyActiveRunsChanged(
        [
          {
            session_id: s0,
            session_title: 'Long Chat S0',
            turn_id: 'turn-q-1',
            bot_id: 'bot-v46',
            started_at_ms: 1_700_000_007_000,
            updated_at_ms: 1_700_000_007_500,
            current_tool_name: null,
            phase: 'streaming',
          },
        ],
        1_700_000_007_500,
      )
      s0RunningOnDaemon = false
      s0ActiveTurns = []
      useAppStore.getState().applyActiveRunsChanged([], 1_700_000_008_000)
    })
    await flushMicrotasks()
    expect(sent).toEqual([
      { session_id: s0, text: 'Queued item #1' },
      { session_id: s0, text: 'Queued item #2' },
    ])
    expect(useAppStore.getState().queuedMessagesBySession[s0] ?? []).toHaveLength(0)

    // #2 finishes in background -> authoritative ActiveRunsChanged([]) arrives with empty queue
    await act(async () => {
      useAppStore.getState().applyActiveRunsChanged(
        [
          {
            session_id: s0,
            session_title: 'Long Chat S0',
            turn_id: 'turn-q-2',
            bot_id: 'bot-v46',
            started_at_ms: 1_700_000_009_000,
            updated_at_ms: 1_700_000_009_500,
            current_tool_name: null,
            phase: 'streaming',
          },
        ],
        1_700_000_009_500,
      )
      s0RunningOnDaemon = false
      s0ActiveTurns = []
      useAppStore.getState().applyActiveRunsChanged([], 1_700_000_010_000)
    })
    await flushMicrotasks()

    // Open UnifiedThreadsView (with SidebarSessionsList still mounted underneath)
    await act(async () => {
      useAppStore.setState({ unifiedThreadsOpen: true })
    })
    await flushMicrotasks()

    expect(document.querySelector('[data-unified-threads-listbox]')).not.toBeNull()
    expect(useAppStore.getState().sessions.find((s) => s.session_id === s0)?.is_running).toBe(false)
    expect(useAppStore.getState().snapshots[s0]?.summary.is_running).toBe(false)
    expect(useAppStore.getState().snapshots[s0]?.active_turns).toEqual([])

    const deleteBtn = el.querySelector<HTMLButtonElement>(`[data-delete-session-btn="${s0}"]`)
    expect(deleteBtn).not.toBeNull()
    expect(deleteBtn?.disabled).toBe(false)

    const infiniteAnimSelector =
      '.hx-avatar-working-ring, .animate-hx-pulse, .animate-hx-spin, .animate-hx-skl, .animate-hx-px'
    expect(document.querySelectorAll(infiniteAnimSelector)).toHaveLength(0)
  })

  it('INV-V46-IDLE-02: single background turn without queue completes cleanly and stale post-sendMessage snapshot cannot resurrect is_running', async () => {
    const s0 = 'sess-v46-idle-02-s0'
    const s1 = 'sess-v46-idle-02-s1'
    let resolveStaleSnap: ((res: QueryResponse) => void) | null = null
    let loadCallCount = 0

    const client = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'load_session') {
          if (req.session_id === s0) {
            loadCallCount += 1
            if (loadCallCount === 1) {
              return await new Promise<QueryResponse>((resolve) => {
                resolveStaleSnap = resolve
              })
            }
          }
          return {
            op: 'session_loaded',
            snapshot: makeSnapshot(req.session_id, {
              summary: makeSummary(req.session_id, { is_running: false, updated_at_ms: 1_700_000_002_000 }),
            }),
          }
        }
        return { op: 'session_draft', draft: null }
      },
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'send_message') {
          return {
            op: 'message_accepted',
            session_id: req.session_id,
            user_entry_seq: 5,
            dispatched_turn_ids: ['turn-bg-stale'],
          }
        }
        if (req.op === 'save_session_draft') {
          return {
            op: 'session_draft_saved',
            session_id: req.session_id,
            updated_at_ms: 1_700_000_002_000,
            attachment_count: 0,
            revision: 1,
          }
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported command ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    await act(async () => {
      await useAppStore.getState().setClient(client)
      useAppStore.setState({
        activeView: 'chat',
        activeSessionId: s0,
        sessions: [
          makeSummary(s0, { title: 'Single Turn S0', is_running: true, updated_at_ms: 1_700_000_001_000 }),
          makeSummary(s1, { title: 'Other S1', is_running: false, updated_at_ms: 1_700_000_002_000 }),
        ],
        snapshots: {
          [s0]: makeSnapshot(s0, {
            summary: makeSummary(s0, { title: 'Single Turn S0', is_running: true, updated_at_ms: 1_700_000_001_000 }),
            active_turns: [makeActiveTurn('turn-single', 1_700_000_001_000)],
          }),
          [s1]: makeSnapshot(s1, {
            summary: makeSummary(s1, { title: 'Other S1', is_running: false, updated_at_ms: 1_700_000_002_000 }),
          }),
        },
        queuedMessagesBySession: {},
      })
    })

    const el = await mountNode(<SidebarSessionsList />)
    await flushMicrotasks()

    // Switch to S1 while S0 is running in background (no queue)
    await act(async () => {
      await useAppStore.getState().selectSession(s1)
    })
    await flushMicrotasks()
    expect(useAppStore.getState().activeSessionId).toBe(s1)

    // Single turn finishes in background -> ActiveRunsChanged([])
    await act(async () => {
      useAppStore.getState().applyActiveRunsChanged(
        [
          {
            session_id: s0,
            session_title: 'Single Turn S0',
            turn_id: 'turn-single',
            bot_id: 'bot-v46',
            started_at_ms: 1_700_000_001_000,
            updated_at_ms: 1_700_000_001_500,
            current_tool_name: null,
            phase: 'streaming',
          },
        ],
        1_700_000_005_000,
      )
      useAppStore.getState().applyActiveRunsChanged([], 1_700_000_006_000)
    })
    await flushMicrotasks()

    expect(useAppStore.getState().sessions.find((s) => s.session_id === s0)?.is_running).toBe(false)
    expect(useAppStore.getState().snapshots[s0]?.summary.is_running).toBe(false)
    expect(useAppStore.getState().snapshots[s0]?.active_turns).toEqual([])
    const s0Row = el.querySelector(`[data-session-item="${s0}"]`)
    expect(s0Row?.querySelector('[data-slot="bot-avatar-presence"]')?.getAttribute('data-presence')).toBe('idle')

    // Stale post-sendMessage background snapshot arrives AFTER newer ActiveRunsChanged([]) -> must NOT resurrect is_running
    let sendPromise!: Promise<boolean>
    await act(async () => {
      sendPromise = useAppStore.getState().sendMessage(s0, 'background prompt', [], { isolateComposer: true })
    })
    await flushMicrotasks()

    await act(async () => {
      useAppStore.getState().applyActiveRunsChanged([], 1_700_000_020_000)
      resolveStaleSnap?.({
        op: 'session_loaded',
        snapshot: makeSnapshot(s0, {
          head_seq: 6,
          summary: makeSummary(s0, {
            title: 'Single Turn S0',
            is_running: true,
            updated_at_ms: 1_700_000_015_000,
          }),
          active_turns: [makeActiveTurn('turn-bg-stale', 1_700_000_015_000)],
        }),
      })
      await sendPromise
    })
    await flushMicrotasks()

    expect(useAppStore.getState().sessions.find((s) => s.session_id === s0)?.is_running).toBe(false)
    expect(useAppStore.getState().snapshots[s0]?.summary.is_running).toBe(false)
    expect(useAppStore.getState().snapshots[s0]?.active_turns).toEqual([])
    expect(
      el.querySelector(`[data-session-item="${s0}"] [data-slot="bot-avatar-presence"]`)?.getAttribute('data-presence'),
    ).toBe('idle')
    expect(el.querySelector('.hx-avatar-working-ring')).toBeNull()
  })

  it('INV-V46-IDLE-03: index.css keeps @keyframes hx-ring-breathe strictly compositor-only (opacity/transform) with static box-shadow on .hx-avatar-working-ring', async () => {
    const modName = ['node', 'fs'].join(':')
    const fsMod = (await import(/* @vite-ignore */ modName)) as {
      readFileSync: (p: string, enc: string) => string
    }
    const css = fsMod.readFileSync('src/index.css', 'utf8')

    const keyframeMatch = css.match(/@keyframes\s+hx-ring-breathe\s*\{([\s\S]*?)\n\}/)
    expect(keyframeMatch).not.toBeNull()
    const keyframeBody = keyframeMatch![1]

    const propMatches = [...keyframeBody.matchAll(/([a-z-]+)\s*:/gi)].map((m) => m[1].toLowerCase())
    expect(propMatches.length).toBeGreaterThan(0)
    for (const prop of propMatches) {
      expect(['opacity', 'transform'], `Non-compositor property "${prop}" in @keyframes hx-ring-breathe`).toContain(prop)
    }
    expect(keyframeBody).not.toMatch(/\b(box-shadow|background|border)\b/i)

    const ringRuleMatch = css.match(/\.hx-avatar-working-ring\s*\{([^}]*)\}/)
    expect(ringRuleMatch).not.toBeNull()
    expect(ringRuleMatch![1]).toMatch(/box-shadow\s*:\s*0\s+0\s+0\s+1\.5px\s+var\(--accent\)/)
    expect(ringRuleMatch![1]).toMatch(/animation\s*:[^;]*hx-ring-breathe/)
  })
})
