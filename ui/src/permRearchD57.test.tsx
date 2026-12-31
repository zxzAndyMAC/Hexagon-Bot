// PERM-REARCH-UI (Track U1) Regression Suite:
// - INV-D85-CSS-01..02: 21/21 GPU-only @keyframes (opacity/transform), zero background-clip:text
//   shimmer classes, ComposerAttachmentTray keeps `absolute`, Shimmer drops `text-transparent`,
//   .flash-row uses ::after opacity overlay, and skeleton primitives use .hx-skl-bar.
// - INV-V46-SEC3-05..06: Post-write blind-retry hard-lock (hoisted above stale_attempt_epoch /
//   backend_unavailable, below unknown_side_effect_in_flight) in formatProtocolError, ChatView,
//   and ChatMessageItem; 4 exact daemon English strings localized in NeedsYouView & AskQuestionWizardCard.
// - INV-V46-SEC4-04..05: openBrowserSession conflict self-heal via get_browser_frame_summary probe;
//   non-destructive localized file:// guidance preserving ready browser session & rendered frame.
// - INV-V46-SEC5-01..03,05: Passive-hiring & manual-start conflict gate (zero old Q&A flash,
//   Cancel/Continue/Replace paths, cold-start hydration race, conflict refresh, 7-locale parity).
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  AskWizardView,
  BrowserFrameSummary,
  CanonicalSessionSnapshot,
  CommandRequest,
  CommandResponse,
  HiringSessionView,
  NeedsYouEntry,
  QueryRequest,
  QueryResponse,
  QuestionBubbleView,
  SessionId,
  SessionSummary,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException, type HexClient } from '@/transport'
import { DEFAULT_BROWSER_VIEWPORT } from '@/lib/browserViewport'
import {
  formatProtocolErrorMessage,
  hasModifiedWorkspaceFailure,
  isFileUrlBlockedError,
  localizeDaemonPromptText,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import { ComposerAttachmentTray } from '@/components/chat/ComposerAttachmentTray'
import { Shimmer } from '@/components/ui/spinner'
import { Skeleton } from '@/components/ui/skeleton'
import { Progress } from '@/components/ui/progress'
import { DropdownMenuSkeleton } from '@/components/ui/dropdown-menu'
import { ChatView } from '@/components/views/ChatView'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { NeedsYouView } from '@/components/views/NeedsYouView'
import { AskQuestionWizardCard, QuestionBubbleCard } from '@/components/chat/AskQuestionWizardCard'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { HiringDrawer } from '@/components/hiring/HiringDrawer'
import { TooltipProvider } from '@/components/ui/tooltip'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const VALID_PNG_BASE64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='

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
    title: 'PermRearch D57 Test',
    target: { kind: 'direct_bot', bot_id: 'bot-d57' },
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
  overrides: Partial<CanonicalSessionSnapshot> = {},
): CanonicalSessionSnapshot {
  return {
    summary: makeSummary(sid, overrides.summary),
    from_seq: 0,
    entries: overrides.entries ?? [],
    head_seq: overrides.head_seq ?? (overrides.entries?.length ?? 0),
    truncated: overrides.truncated ?? false,
    active_turns: overrides.active_turns ?? [],
    active_cua: null,
    context_usage: null,
    proposed_plans: [],
  }
}

function makeFrame(sid: SessionId, seq = 1, epoch = 1, origin = 'http://127.0.0.1:4173'): BrowserFrameSummary {
  return {
    frame_id: { session_id: sid, target_generation: 1, document_epoch: epoch, sequence: seq },
    origin,
    viewport: DEFAULT_BROWSER_VIEWPORT,
    viewport_box: { x: 0, y: 0, width: 1280, height: 750 },
    png_byte_len: 68,
    captured_at_ms: Date.now(),
  }
}

function createMockClient(handlers: {
  query?: (req: QueryRequest) => Promise<QueryResponse>
  command?: (req: CommandRequest) => Promise<CommandResponse>
}): HexClient {
  const noopSub = {
    subscriptionId: 'sub-d57',
    topic: { kind: 'active_runs' as const },
    getCurrentSubscriptionId: () => 'sub-d57',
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
      if (req.op === 'list_needs_you') return { op: 'needs_you_list', entries: [] }
      if (req.op === 'list_ask_wizards') {
        return { op: 'ask_wizard_list', session_id: req.session_id, wizards: [] }
      }
      if (req.op === 'list_question_bubbles') {
        return { op: 'question_bubble_list', parent_session_id: req.parent_session_id, bubbles: [] }
      }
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
    subscribe: vi.fn(async (topic) => ({ ...noopSub, topic })),
    unsubscribe: vi.fn(async () => {}),
    pickAndBindWorkspace: vi.fn(async () => ({ status: 'cancelled' as const })),
  }
}

function parseAllKeyframes(css: string): Array<{ name: string; body: string; properties: string[] }> {
  const results: Array<{ name: string; body: string; properties: string[] }> = []
  const re = /@keyframes\s+([\w-]+)\s*\{/g
  let match: RegExpExecArray | null
  while ((match = re.exec(css)) !== null) {
    const name = match[1]
    let depth = 0
    let bodyStart = -1
    let bodyEnd = -1
    for (let i = match.index; i < css.length; i += 1) {
      const ch = css[i]
      if (ch === '{') {
        depth += 1
        if (depth === 1) bodyStart = i + 1
      } else if (ch === '}') {
        depth -= 1
        if (depth === 0) {
          bodyEnd = i
          break
        }
      }
    }
    if (bodyStart < 0 || bodyEnd < 0) {
      throw new Error(`Unterminated @keyframes ${name}`)
    }
    const body = css.slice(bodyStart, bodyEnd)
    const stripped = body.replace(/\/\*[\s\S]*?\*\//g, '')
    const properties: string[] = []
    const stepRe = /\{([^}]*)\}/g
    let stepMatch: RegExpExecArray | null
    while ((stepMatch = stepRe.exec(stripped)) !== null) {
      const decls = stepMatch[1].split(';')
      for (const rawDecl of decls) {
        const decl = rawDecl.trim()
        if (!decl) continue
        const colonIdx = decl.indexOf(':')
        if (colonIdx > 0) {
          properties.push(decl.slice(0, colonIdx).trim().toLowerCase())
        }
      }
    }
    results.push({ name, body, properties })
  }
  return results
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
    await i18n.changeLanguage('zh-CN')
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
    useAppStore.setState({
      toasts: [],
      needsYouEntries: [],
      askWizardsById: {},
      questionBubblesById: {},
      sessionErrors: {},
      browserNavigationNotice: null,
      browserLastOpenError: null,
      browserAnnotateMode: false,
      sidecarOpen: false,
      hiringSession: null,
      hiringEntryContext: null,
      hiringDraftBannerDismissed: false,
      hiringError: null,
      hiringLastOfferedBot: null,
      dismissedHiringSuggestionsBySession: {},
      activeView: 'chat',
    })
  })
})

describe('INV-D85-CSS-01..02: 21/21 GPU-only CSS animations & zero-regression primitive layout', () => {
  it('INV-D85-CSS-01: parses all 21/21 @keyframes in ui/src/index.css as strictly compositor-only (opacity/transform) with zero background-clip:text', async () => {
    const modName = ['node', 'fs'].join(':')
    const fsMod = (await import(/* @vite-ignore */ modName)) as {
      readFileSync: (p: string, enc: string) => string
    }
    const css = fsMod.readFileSync('src/index.css', 'utf8')
    const keyframes = parseAllKeyframes(css)

    expect(keyframes).toHaveLength(21)
    for (const kf of keyframes) {
      expect(kf.properties.length, `@keyframes ${kf.name} should animate at least one property`).toBeGreaterThan(0)
      for (const prop of kf.properties) {
        expect(
          ['opacity', 'transform'],
          `Non-compositor property "${prop}" found in @keyframes ${kf.name}`,
        ).toContain(prop)
      }
      expect(kf.body, `@keyframes ${kf.name} must not animate background/box-shadow/border`).not.toMatch(
        /\b(background|background-position|box-shadow|border)\b/i,
      )
    }

    // Zero background-clip: text on animated shimmer classes
    expect(css).not.toMatch(/background-clip\s*:\s*text/i)
    expect(css).not.toMatch(/-webkit-background-clip\s*:\s*text/i)

    // .flash-row animates ::after overlay opacity (never opacity on .flash-row body itself)
    const flashBodyMatch = css.match(/\.flash-row\s*\{([^}]*)\}/)
    expect(flashBodyMatch).not.toBeNull()
    expect(flashBodyMatch![1]).not.toMatch(/animation\s*:/i)
    const flashAfterMatch = css.match(/\.flash-row::after\s*\{([^}]*)\}/)
    expect(flashAfterMatch).not.toBeNull()
    expect(flashAfterMatch![1]).toMatch(/pointer-events\s*:\s*none/)
    expect(flashAfterMatch![1]).toMatch(/animation\s*:[^;]*flash-row/)

    // .hx-skl-bar::after sweep uses only existing --canvas / --hover-2 tokens
    const sklBarMatch = css.match(/\.hx-skl-bar\s*\{([^}]*)\}/)
    const sklAfterMatch = css.match(/\.hx-skl-bar::after\s*\{([^}]*)\}/)
    expect(sklBarMatch?.[1]).toContain('var(--canvas)')
    expect(sklAfterMatch?.[1]).toContain('var(--hover-2)')
    expect(sklAfterMatch?.[1]).toMatch(/animation\s*:[^;]*hx-skl/)
  })

  it('INV-D85-CSS-02: ComposerAttachmentTray keeps absolute positioning, Shimmer drops text-transparent, and skeleton primitives use hx-skl-bar', async () => {
    const el = await mountNode(
      <div>
        <ComposerAttachmentTray
          attachments={[]}
          activeMediaBatchId="batch-d85"
          onRemove={() => {}}
          onPreviewText={() => {}}
        />
        <Shimmer>Loading status</Shimmer>
        <Skeleton />
        <Progress loading />
        <DropdownMenuSkeleton label="Loading items" />
      </div>,
    )

    const batchBar = el.querySelector('[data-slot="media-batch-bar"]')!
    expect(batchBar).not.toBeNull()
    const progressTrack = batchBar.querySelector<HTMLElement>(':scope > div[aria-hidden="true"]')!
    expect(progressTrack).not.toBeNull()
    expect(progressTrack.classList.contains('absolute')).toBe(true)
    expect(progressTrack.classList.contains('relative')).toBe(false)
    const innerSweep = progressTrack.querySelector<HTMLElement>('span')!
    expect(innerSweep).not.toBeNull()
    expect(innerSweep.classList.contains('animate-hx-skl')).toBe(true)
    expect(innerSweep.className).toContain('motion-reduce:hidden')

    const shimmerEl = el.querySelector<HTMLElement>('[data-slot="shimmer"]')!
    expect(shimmerEl).not.toBeNull()
    expect(shimmerEl.classList.contains('animate-hx-sh')).toBe(true)
    expect(shimmerEl.classList.contains('text-ink-2')).toBe(true)
    expect(shimmerEl.classList.contains('text-transparent')).toBe(false)
    expect(shimmerEl.classList.contains('bg-clip-text')).toBe(false)

    const skeletonEl = el.querySelector<HTMLElement>('[data-slot="skeleton"]')!
    expect(skeletonEl.classList.contains('hx-skl-bar')).toBe(true)

    const progressEl = el.querySelector<HTMLElement>('[data-slot="progress"]')!
    expect(progressEl.classList.contains('hx-skl-bar')).toBe(true)

    const menuSkeletonRows = el.querySelectorAll<HTMLElement>('[data-slot="dropdown-menu-skeleton"] > span')
    expect(menuSkeletonRows).toHaveLength(3)
    for (const row of menuSkeletonRows) {
      expect(row.classList.contains('hx-skl-bar')).toBe(true)
    }
  })
})

describe('INV-V46-SEC3-05..06: Post-write blind-retry hard-lock & budget.png daemon string i18n', () => {
  it('INV-V46-SEC3-05: hoists WORKSPACE_MODIFIED_FAILURE_RE above stale_attempt_epoch/backend_unavailable and hides blind retry in ChatView & ChatMessageItem', async () => {
    const modifiedMsg = 'Turn failed after modifying workspace files (3): src/a.ts, src/b.ts, src/c.ts'
    expect(hasModifiedWorkspaceFailure(modifiedMsg)).toBe(true)
    expect(hasModifiedWorkspaceFailure('stale_attempt_epoch')).toBe(false)

    // 1. Combined stale_attempt_epoch + modified-workspace failure resolves to safe check/rollback guidance (0 retry actions)
    const staleModifiedModel = parseStructuredChatError({
      code: 'stale_attempt_epoch',
      message: modifiedMsg,
      details: 'stale_attempt_epoch',
    })
    expect(staleModifiedModel.category).toBe('generic')
    expect(staleModifiedModel.title).toBe(i18n.t('errors.turnFailedModifiedWorkspaceTitle', { count: 3 }))
    expect(staleModifiedModel.reason).toBe(
      i18n.t('errors.turnFailedModifiedWorkspaceDesc', { paths: 'src/a.ts, src/b.ts, src/c.ts' }),
    )
    expect(staleModifiedModel.primaryAction?.kind).toBe('open_turn_diff')
    expect(staleModifiedModel.secondaryAction).toBeNull()

    // 2. Combined backend_unavailable + modified-workspace failure also resolves to safe guidance (0 retry actions)
    const unavailableModifiedModel = parseStructuredChatError({
      code: 'backend_unavailable',
      message: modifiedMsg,
      details: 'backend_transient:agy:gemini-4-neon',
    })
    expect(unavailableModifiedModel.primaryAction?.kind).toBe('open_turn_diff')
    expect(unavailableModifiedModel.secondaryAction).toBeNull()
    expect(unavailableModifiedModel.title).toBe(i18n.t('errors.turnFailedModifiedWorkspaceTitle', { count: 3 }))

    // 3. unknown_side_effect_in_flight still takes precedence over modified-workspace card
    const unknownSideEffectModel = parseStructuredChatError({
      code: 'unknown_side_effect_in_flight',
      message: modifiedMsg,
      recovery_action: { kind: 'inspect_unknown_side_effect', session_id: 'sess-sec3', turn_id: 'turn-1' },
    })
    expect(unknownSideEffectModel.primaryAction?.kind).toBe('inspect_unknown_side_effect')

    // 4. Toast formatting also hoists modified-workspace over stale_attempt_epoch
    const toastMsg = formatProtocolErrorMessage({
      code: 'stale_attempt_epoch',
      message: modifiedMsg,
      details: 'stale_attempt_epoch',
      retryable: true,
      recovery_action: { kind: 'none' },
    })
    expect(toastMsg).toBe(
      i18n.t('errors.turnFailedModifiedWorkspaceToast', {
        count: 3,
        paths: 'src/a.ts, src/b.ts, src/c.ts',
      }),
    )

    // 5. ChatView suppresses retry buttons on inline error AND suppresses retry-last-turn-bar on trailing notice
    const sid = 'sess-sec3-lock'
    const userEntry: TimelineEntry = {
      session_id: sid,
      seq: 1,
      timestamp_ms: 1_700_000_001_000,
      kind: { kind: 'user_message', text: 'Update files', mentions: [], attachments: [], reply_to: null },
    }
    const noticeEntry: TimelineEntry = {
      session_id: sid,
      seq: 2,
      timestamp_ms: 1_700_000_002_000,
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'stale_attempt_epoch',
        message: modifiedMsg,
      },
    }
    const mockClient = createMockClient({})
    await act(async () => {
      await useAppStore.getState().setClient(mockClient)
      useAppStore.setState({
        activeSessionId: sid,
        sessions: [makeSummary(sid)],
        snapshots: { [sid]: makeSnapshot(sid, { entries: [userEntry, noticeEntry], head_seq: 2 }) },
        sessionErrors: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-sec3',
            error: {
              code: 'stale_attempt_epoch',
              message: modifiedMsg,
              details: 'stale_attempt_epoch',
              retryable: true,
              recovery_action: { kind: 'none' },
            },
          },
        },
      })
    })
    const chatEl = await mountNode(<ChatView />)
    await flushMicrotasks()
    expect(chatEl.querySelector('[data-slot="session-inline-error"]')).not.toBeNull()
    expect(chatEl.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    expect(chatEl.querySelector('[data-error-primary-action="retry_last_turn"]')).toBeNull()
    expect(chatEl.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()

    // Clear inline error -> trailing modified-workspace system_notice STILL locks canRetryLastTurn & canRetryNoticeTurn
    await act(async () => {
      useAppStore.setState({ sessionErrors: {} })
    })
    await flushMicrotasks()
    expect(chatEl.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()
    expect(chatEl.querySelector('[data-retry-last-turn-btn]')).toBeNull()

    // 6. Direct ChatMessageItem render of modified-workspace notice renders zero retry controls
    const msgEl = await mountNode(
      <ChatMessageItem
        entry={noticeEntry}
        sessionId={sid}
        isGroupChat={false}
        isGroupedContinuation={false}
        spacingClass="pt-4"
        spacingKind="cross"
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
    expect(msgEl.querySelector('[data-structured-error-card="true"]')).not.toBeNull()
    expect(msgEl.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    expect(msgEl.querySelector('[data-error-primary-action="retry_last_turn"]')).toBeNull()
  })

  it('INV-V46-SEC3-06: localizes all 4 exact budget.png daemon English strings in NeedsYouView & AskQuestionWizardCard across zh-CN, en, and all 7 locales', async () => {
    const entry: NeedsYouEntry = {
      item_id: 'ny-budget-1',
      title: 'Bot question',
      summary: 'Coordinator budget reached. Review the remaining assignments.',
      severity: 'medium',
      workspace_scope_id: null,
      bot_id: null,
      detail: {
        kind: 'bot_question',
        session_id: 'sess-budget-1',
        turn_id: 'turn-budget-1',
        bot_id: 'bot-coord',
        question: 'Coordinator budget reached. Review the remaining assignments.',
        options: [
          { option_id: 'stop', label: 'Keep stopped', description: '', recommended: true },
          { option_id: 'review', label: 'Review limits before retrying', description: '', recommended: false },
        ],
        allow_multiple: false,
      },
      requires_host_approval_receipt: false,
      rev: 1,
      created_at_ms: 1_700_000_000_000,
    }

    const wizard: AskWizardView = {
      wizard_id: 'wiz-budget-1',
      session_id: 'sess-budget-1',
      turn_id: 'turn-budget-1',
      state: 'pending',
      questions: [
        {
          question_id: 'q1',
          header: 'Bot question',
          prompt: 'Coordinator budget reached. Review the remaining assignments.',
          multi_select: false,
          allow_custom_text: false,
          options: [
            { option_id: 'stop', label: 'Keep stopped', description: null, recommended: true },
            { option_id: 'review', label: 'Review limits before retrying', description: null, recommended: false },
          ],
          context_refs: [],
        },
      ],
      draft_answers: [],
      needs_you_item_id: null,
      expires_at_ms: 1_700_000_300_000,
      created_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_000_000,
    }

    const bubble: QuestionBubbleView = {
      bubble_id: 'bub-budget-1',
      parent_session_id: 'sess-budget-1',
      child_task_id: 'task-budget-1',
      bubble_epoch: 1,
      kind: 'product_or_risk_decision',
      state: 'pending',
      question: 'Coordinator budget reached. Review the remaining assignments.',
      evidence_refs: [],
      created_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_000_000,
    }

    const mockClient = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'list_needs_you') return { op: 'needs_you_list', entries: [entry] }
        if (req.op === 'list_ask_wizards') {
          return { op: 'ask_wizard_list', session_id: req.session_id, wizards: [wizard] }
        }
        if (req.op === 'list_question_bubbles') {
          return { op: 'question_bubble_list', parent_session_id: req.parent_session_id, bubbles: [bubble] }
        }
        return { op: 'session_draft', draft: null }
      },
    })

    // Test zh-CN localization
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
      await useAppStore.getState().setClient(mockClient)
      useAppStore.setState({ activeSessionId: null, needsYouEntries: [entry] })
    })

    const elZh = await mountNode(
      <div>
        <NeedsYouView />
        <AskQuestionWizardCard wizard={wizard} />
        <QuestionBubbleCard bubble={bubble} />
      </div>,
    )
    await flushMicrotasks()

    const zhText = elZh.textContent ?? ''
    expect(zhText).toContain(zhCnLocale.needsYou.botQuestionTitle)
    expect(zhText).toContain(zhCnLocale.needsYou.coordinatorBudgetReached)
    expect(zhText).toContain(zhCnLocale.needsYou.haltOptionKeepStopped)
    expect(zhText).toContain(zhCnLocale.needsYou.haltOptionReviewLimits)
    expect(zhText).not.toContain('Bot question')
    expect(zhText).not.toContain('Coordinator budget reached. Review the remaining assignments.')
    expect(zhText).not.toContain('Keep stopped')
    expect(zhText).not.toContain('Review limits before retrying')

    // Test en localization
    await act(async () => {
      await i18n.changeLanguage('en')
    })
    const enText = elZh.textContent ?? ''
    expect(enText).toContain(enLocale.needsYou.botQuestionTitle)
    expect(enText).toContain(enLocale.needsYou.coordinatorBudgetReached)
    expect(enText).toContain(enLocale.needsYou.haltOptionKeepStopped)
    expect(enText).toContain(enLocale.needsYou.haltOptionReviewLimits)
    expect(localizeDaemonPromptText('Unrelated custom prompt')).toBe('Unrelated custom prompt')

    // 7-locale parity, 0 FORBIDDEN_RE, 0 CJK leaks in Latin locales for all 6 new keys
    const allLocales = {
      en: enLocale,
      es: esLocale,
      fr: frLocale,
      ja: jaLocale,
      pt: ptLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
    }
    const latinLocales = new Set(['en', 'es', 'fr', 'pt'])
    for (const [lang, loc] of Object.entries(allLocales)) {
      const vals = [
        loc.needsYou.botQuestionTitle,
        loc.needsYou.coordinatorBudgetReached,
        loc.needsYou.haltOptionKeepStopped,
        loc.needsYou.haltOptionReviewLimits,
        loc.errors.browserFileUrlBlockedTitle,
        loc.errors.browserFileUrlBlocked,
      ]
      for (const val of vals) {
        expect(typeof val === 'string' && val.trim().length > 0, `${lang} missing value`).toBe(true)
        expect(FORBIDDEN_RE.test(val), `${lang} hit FORBIDDEN_RE: ${val}`).toBe(false)
        if (latinLocales.has(lang)) {
          expect(CJK_RE.test(val), `${lang} leaked CJK: ${val}`).toBe(false)
        }
      }
      expect(loc.errors.browserFileUrlBlocked).toContain('http://127.0.0.1:<port>')
    }
  })
})

describe('INV-V46-SEC4-04..05: Browser conflict self-heal & non-destructive file:// guidance', () => {
  it('INV-V46-SEC4-04: openBrowserSession probes get_browser_frame_summary on conflict and self-heals to ready when alive', async () => {
    const sid = 'sess-sec4-heal'
    const liveFrame = makeFrame(sid, 4, 2, 'http://127.0.0.1:4173/dashboard')
    let summaryState: 'ready' | 'closed' = 'ready'
    let summaryProbeCount = 0

    const client = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_browser_frame_summary') {
          summaryProbeCount += 1
          return {
            op: 'browser_frame_summary',
            session_id: sid,
            state: summaryState,
            frame: summaryState === 'ready' ? liveFrame : null,
          }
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
        if (req.op === 'open_browser_session') {
          throw new ProtocolErrorException({
            code: 'conflict',
            message: 'Browser session already open',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        if (req.op === 'close_browser_session') {
          return { op: 'browser_session_closed', session_id: sid, state: 'closed', cleanup: 'confirmed' }
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    const origCreateUrl = URL.createObjectURL
    URL.createObjectURL = vi.fn(() => 'blob:sec4-self-healed')
    try {
      await act(async () => {
        await useAppStore.getState().setClient(client)
        await useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
      })
      await flushMicrotasks()

      expect(summaryProbeCount).toBeGreaterThanOrEqual(1)
      expect(useAppStore.getState().browserLifecycle).toBe('ready')
      expect(useAppStore.getState().browserFrame).toEqual(liveFrame)
      expect(useAppStore.getState().browserFrameBlobUrl).toBe('blob:sec4-self-healed')
      expect(useAppStore.getState().browserLastOpenError).toBeNull()
      expect(useAppStore.getState().toasts).toHaveLength(0)

      // When conflict occurs and probe confirms session is NOT ready (e.g. owned by another session), fail closed
      summaryState = 'closed'
      const otherSid = 'sess-sec4-other'
      await act(async () => {
        await useAppStore.getState().openBrowserSession(otherSid, DEFAULT_BROWSER_VIEWPORT)
      })
      await flushMicrotasks()
      expect(useAppStore.getState().browserLifecycle).toBe('closed')
      expect(useAppStore.getState().browserLastOpenError).toBeTruthy()
    } finally {
      URL.createObjectURL = origCreateUrl
    }
  })

  it('INV-V46-SEC4-05: displays localized http://127.0.0.1:<port> guidance for blocked file:// URLs without closing or clearing the ready browser session', async () => {
    const sid = 'sess-sec4-file'
    const backendFileErr =
      'file:// URLs are blocked in the built-in browser for security; serve the page over http://127.0.0.1:<port>.'
    expect(isFileUrlBlockedError(backendFileErr)).toBe(true)

    const formattedZh = formatProtocolErrorMessage({
      code: 'validation_failed',
      message: backendFileErr,
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(formattedZh).toBe(zhCnLocale.errors.browserFileUrlBlocked)
    expect(formattedZh).toContain('http://127.0.0.1:<port>')

    const structured = parseStructuredChatError({
      code: 'validation_failed',
      message: backendFileErr,
    })
    expect(structured.title).toBe(zhCnLocale.errors.browserFileUrlBlockedTitle)
    expect(structured.reason).toContain('http://127.0.0.1:<port>')
    expect(structured.primaryAction).toBeNull()

    const liveFrame = makeFrame(sid, 7, 3, 'http://127.0.0.1:4173/app')
    let closeCalls = 0
    const client = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_browser_frame_summary') {
          return { op: 'browser_frame_summary', session_id: sid, state: 'ready', frame: liveFrame }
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
        const raw = req as unknown as { op: string; action?: { kind: string; url?: string } }
        if (raw.op === 'open_browser_session') {
          return { op: 'browser_session_opened', session_id: sid, state: 'ready', viewport: DEFAULT_BROWSER_VIEWPORT }
        }
        if (raw.op === 'close_browser_session') {
          closeCalls += 1
          return { op: 'browser_session_closed', session_id: sid, state: 'closed', cleanup: 'confirmed' }
        }
        if (raw.op === 'set_browser_screencast') {
          return { op: 'browser_screencast_updated', session_id: sid, active: true } as unknown as CommandResponse
        }
        if (raw.op === 'navigate_browser') {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: backendFileErr,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${raw.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    const origCreateUrl = URL.createObjectURL
    URL.createObjectURL = vi.fn(() => 'blob:sec4-ready-frame')
    try {
      await act(async () => {
        await useAppStore.getState().setClient(client)
        useAppStore.setState({
          activeSessionId: sid,
          sidecarOpen: true,
          browserUrl: 'http://127.0.0.1:4173/app',
        })
      })
      const sidecarEl = await mountNode(<BrowserCuaSidecar isVisible />)
      await flushMicrotasks()

      expect(useAppStore.getState().browserLifecycle).toBe('ready')
      expect(useAppStore.getState().browserFrameBlobUrl).toBe('blob:sec4-ready-frame')
      expect(closeCalls).toBe(0)

      // 1. Attempt to navigate directly to file:// URL -> blocked non-destructively
      let navOk = true
      await act(async () => {
        navOk = await useAppStore.getState().navigateBrowser(sid, {
          kind: 'navigate',
          url: 'file:///tmp/preview.html',
        })
      })
      await flushMicrotasks()

      expect(navOk).toBe(false)
      expect(closeCalls).toBe(0)
      expect(useAppStore.getState().browserLifecycle).toBe('ready')
      expect(useAppStore.getState().browserFrame).toEqual(liveFrame)
      expect(useAppStore.getState().browserFrameBlobUrl).toBe('blob:sec4-ready-frame')

      const guidance = sidecarEl.querySelector('[data-browser-file-url-guidance]')
      expect(guidance).not.toBeNull()
      expect(guidance?.textContent).toContain('http://127.0.0.1:<port>')
      expect(sidecarEl.querySelector('[data-browser-frame-img]')).not.toBeNull()

      // Dismiss guidance notice cleanly
      await act(async () => {
        sidecarEl.querySelector<HTMLButtonElement>('[data-browser-dismiss-notice-btn]')?.click()
      })
      expect(sidecarEl.querySelector('[data-browser-file-url-guidance]')).toBeNull()

      // 2. Backend-thrown file:// error on navigate_browser ALSO preserves ready state and shows guidance
      await act(async () => {
        navOk = await useAppStore.getState().navigateBrowser(sid, {
          kind: 'navigate',
          url: 'http://127.0.0.1:4173/redirect-to-file',
        })
      })
      await flushMicrotasks()
      expect(navOk).toBe(false)
      expect(closeCalls).toBe(0)
      expect(useAppStore.getState().browserLifecycle).toBe('ready')
      expect(useAppStore.getState().browserFrame).toEqual(liveFrame)
      expect(sidecarEl.querySelector('[data-browser-file-url-guidance]')?.textContent).toContain(
        'http://127.0.0.1:<port>',
      )
    } finally {
      URL.createObjectURL = origCreateUrl
    }
  })

  it('INV-V46-SEC4B-04: reuses in-flight openPromise during opening (0 close/teardown, single open) and prevents initial capture from colliding with first navigateBrowser', async () => {
    const sid = 'sess-sec4b-races'
    const navFrame = makeFrame(sid, 12, 4, 'http://127.0.0.1:4173/first-load')
    let openCalls = 0
    let closeCalls = 0
    let captureCalls = 0
    let navigateCalls = 0
    let captureInFlight = false
    let overlappingCaptureAndNav = false
    let resolveOpen!: (res: CommandResponse) => void
    let navigatedOnce = false

    const clientA = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_browser_frame_summary') {
          return {
            op: 'browser_frame_summary',
            session_id: sid,
            state: 'ready',
            frame: navigatedOnce ? navFrame : null,
          }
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
        const raw = req as unknown as { op: string }
        if (raw.op === 'open_browser_session') {
          openCalls += 1
          return new Promise<CommandResponse>((resolve) => {
            resolveOpen = resolve
          })
        }
        if (raw.op === 'close_browser_session') {
          closeCalls += 1
          return { op: 'browser_session_closed', session_id: sid, state: 'closed', cleanup: 'confirmed' }
        }
        if (raw.op === 'capture_browser_frame') {
          captureCalls += 1
          captureInFlight = true
          await new Promise((r) => setTimeout(r, 15))
          captureInFlight = false
          return { op: 'browser_frame_captured', frame: makeFrame(sid, 1, 1, 'about:blank') }
        }
        if (raw.op === 'navigate_browser') {
          navigateCalls += 1
          if (captureInFlight) overlappingCaptureAndNav = true
          navigatedOnce = true
          return {
            op: 'browser_navigated',
            session_id: sid,
            viewport: DEFAULT_BROWSER_VIEWPORT,
            outcome_unknown: false,
          }
        }
        if (raw.op === 'set_browser_screencast') {
          return { op: 'browser_screencast_updated', session_id: sid, active: true } as unknown as CommandResponse
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${raw.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    const origCreateUrl = URL.createObjectURL
    URL.createObjectURL = vi.fn(() => 'blob:sec4b-frame')
    try {
      // Part 1 (Race 2C + Race 2B skip): BrowserCuaSidecar starts warm open; while still 'opening',
      // user submits a URL -> single open_browser_session, 0 close_browser_session, 0 initial capture_browser_frame
      await act(async () => {
        await useAppStore.getState().setClient(clientA)
        useAppStore.setState({
          activeSessionId: sid,
          sidecarOpen: true,
          browserUrl: 'http://127.0.0.1:4173/first-load',
        })
      })
      const sidecarEl = await mountNode(<BrowserCuaSidecar isVisible />)
      await flushMicrotasks()

      expect(useAppStore.getState().browserLifecycle).toBe('opening')
      expect(openCalls).toBe(1)
      expect(closeCalls).toBe(0)

      // Trigger form submit while STILL 'opening' (also tests concurrent openBrowserSession reuse)
      const form = sidecarEl.querySelector('form')!
      let extraReusePromise!: Promise<void>
      await act(async () => {
        form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
        extraReusePromise = useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT, {
          deferInitialCapture: true,
        })
      })
      await flushMicrotasks()

      expect(openCalls).toBe(1)
      expect(closeCalls).toBe(0)

      // Now let the single in-flight open_browser_session settle -> navigation runs with 0 initial capture contention
      await act(async () => {
        resolveOpen({
          op: 'browser_session_opened',
          session_id: sid,
          state: 'ready',
          viewport: DEFAULT_BROWSER_VIEWPORT,
        })
        await extraReusePromise
      })
      await flushMicrotasks()

      expect(openCalls).toBe(1)
      expect(closeCalls).toBe(0)
      expect(captureCalls).toBe(0)
      expect(navigateCalls).toBe(1)
      expect(overlappingCaptureAndNav).toBe(false)
      expect(useAppStore.getState().browserLifecycle).toBe('ready')
      expect(useAppStore.getState().browserFrame).toEqual(navFrame)
      expect(useAppStore.getState().toasts).toHaveLength(0)

      // Part 2 (Race 2B serialization): If initial capture_browser_frame is ALREADY in flight when
      // navigateBrowser is invoked directly, navigateBrowser serializes behind it with 0 overlap/Conflict.
      const sid2 = 'sess-sec4b-serialize'
      let resolveCap2!: (res: CommandResponse) => void
      let cap2InFlight = false
      let overlap2 = false
      const events2: string[] = []
      const nav2Frame = makeFrame(sid2, 20, 5, 'http://127.0.0.1:4173/serialized')

      const clientB = createMockClient({
        query: async (req): Promise<QueryResponse> => {
          if (req.op === 'get_browser_frame_summary') {
            return {
              op: 'browser_frame_summary',
              session_id: sid2,
              state: 'ready',
              frame: events2.includes('nav:done') ? nav2Frame : null,
            }
          }
          if (req.op === 'read_browser_frame_chunk') {
            return {
              op: 'browser_frame_chunk',
              session_id: sid2,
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
              session_id: sid2,
              console: [],
              network: [],
              console_capacity: 64,
              network_capacity: 64,
            },
          }
        },
        command: async (req): Promise<CommandResponse> => {
          const raw = req as unknown as { op: string }
          if (raw.op === 'open_browser_session') {
            return { op: 'browser_session_opened', session_id: sid2, state: 'ready', viewport: DEFAULT_BROWSER_VIEWPORT }
          }
          if (raw.op === 'close_browser_session') {
            return { op: 'browser_session_closed', session_id: sid2, state: 'closed', cleanup: 'confirmed' }
          }
          if (raw.op === 'capture_browser_frame') {
            events2.push('cap:start')
            cap2InFlight = true
            return new Promise<CommandResponse>((resolve) => {
              resolveCap2 = (res) => {
                cap2InFlight = false
                events2.push('cap:done')
                resolve(res)
              }
            })
          }
          if (raw.op === 'navigate_browser') {
            if (cap2InFlight) overlap2 = true
            events2.push('nav:start')
            events2.push('nav:done')
            return {
              op: 'browser_navigated',
              session_id: sid2,
              viewport: DEFAULT_BROWSER_VIEWPORT,
              outcome_unknown: false,
            }
          }
          throw new ProtocolErrorException({
            code: 'unsupported',
            message: `Unsupported ${raw.op}`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        },
      })

      await act(async () => {
        root?.unmount()
        root = null
      })
      await act(async () => {
        await useAppStore.getState().setClient(clientB)
      })
      const open2Promise = useAppStore.getState().openBrowserSession(sid2, DEFAULT_BROWSER_VIEWPORT)
      await flushMicrotasks()
      expect(cap2InFlight).toBe(true)

      let nav2Ok = false
      const nav2Promise = useAppStore
        .getState()
        .navigateBrowser(sid2, { kind: 'navigate', url: 'http://127.0.0.1:4173/serialized' })
        .then((ok) => {
          nav2Ok = ok
        })
      await flushMicrotasks()
      // navigate_browser must NOT have fired while capture_browser_frame is still in flight
      expect(events2).toEqual(['cap:start'])

      await act(async () => {
        resolveCap2({ op: 'browser_frame_captured', frame: makeFrame(sid2, 1, 1, 'about:blank') })
        await Promise.all([open2Promise, nav2Promise])
      })
      await flushMicrotasks()

      expect(overlap2).toBe(false)
      expect(nav2Ok).toBe(true)
      expect(events2).toEqual(['cap:start', 'cap:done', 'nav:start', 'nav:done'])
      expect(useAppStore.getState().browserFrame).toEqual(nav2Frame)
    } finally {
      URL.createObjectURL = origCreateUrl
    }
  })
})

function makeHiringSession(overrides: Partial<HiringSessionView> = {}): HiringSessionView {
  return {
    hiring_id: 'hs-sec5-old',
    state: 'interviewing',
    role_intent: 'Rust audio reviewer',
    workspace_scope_id: null,
    target_group_id: null,
    prestudy_status: { kind: 'skipped_by_user' },
    prestudy_summary: null,
    swap_count: 2,
    max_swaps: 8,
    current_candidate: {
      candidate_id: 'cand-old-1',
      ordinal: 1,
      display_name: '林深',
      color_token: 'var(--accent)',
      work_soul_summary: 'Rust reviewer summary',
      work_soul_markdown: '# Rust reviewer',
      recommended_model_id: 'gpt-5',
      recommended_skills: [],
      recommended_mcp_servers: [],
      persona: { enabled: true, calm_mode: false, style_markdown: '', persona_rev: 1 },
    },
    interview_turns: [
      {
        turn_id: 'u-old-1',
        role: 'user',
        text: 'OLD_QA_SENSITIVE_USER_QUESTION_DO_NOT_FLASH',
        interrupted: false,
        created_at_ms: 1_700_000_001_000,
      },
      {
        turn_id: 'c-old-1',
        role: 'candidate',
        text: 'OLD_QA_SENSITIVE_CANDIDATE_ANSWER_DO_NOT_FLASH',
        interrupted: false,
        created_at_ms: 1_700_000_002_000,
      },
    ],
    peer_reviews: [],
    created_at_ms: 1_700_000_000_000,
    updated_at_ms: 1_700_000_002_000,
    expires_at_ms: 1_700_086_400_000,
    ...overrides,
  }
}

describe('INV-V46-SEC5-01..03,05: Passive-hiring & manual-start conflict gate (zero stale draft hijacking)', () => {
  it('INV-V46-SEC5-01: passive suggestion click passes roleTitle/sourceSessionId/source, resets banner flag, and renders HiringConflictGate with zero old Q&A body flash (including cold-start async hydration)', async () => {
    const sid = 'sess-sec5-chat'
    const existingDraft = makeHiringSession()
    const userMsg: TimelineEntry = {
      session_id: sid,
      seq: 1,
      timestamp_ms: 1_700_000_001_000,
      kind: {
        kind: 'user_message',
        text: '帮我招一个前端专家来做设计系统验收',
        mentions: [],
        attachments: [],
        reply_to: null,
      },
    }

    let resolveHydrate!: (res: QueryResponse) => void
    let cancelCalls = 0
    const mockClient = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_active_hiring_session') {
          return new Promise<QueryResponse>((resolve) => {
            resolveHydrate = resolve
          })
        }
        if (req.op === 'get_speech_config') {
          return {
            op: 'speech_config',
            config: {
              tts_enabled: false,
              auto_speak_hiring: false,
              tts_engine: 'apple_speech_synthesizer',
              doubao_tts_resource_id: 'seed_tts30',
              doubao_speaker_id: '',
              doubao_asr_resource_id: '',
              stt_provider_key_states: [],
            } as unknown as Extract<QueryResponse, { op: 'speech_config' }>['config'],
          }
        }
        return { op: 'session_draft', draft: null }
      },
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'cancel_hiring_session') {
          cancelCalls += 1
          return { op: 'hiring_session_closed', hiring_id: req.hiring_id, reason: req.reason }
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    // 1. Click passive suggestion button in ChatView while hiringDraftBannerDismissed === true
    await act(async () => {
      await useAppStore.getState().setClient(mockClient)
      useAppStore.setState({
        activeView: 'chat',
        activeSessionId: sid,
        sessions: [makeSummary(sid)],
        snapshots: { [sid]: makeSnapshot(sid, { entries: [userMsg], head_seq: 1 }) },
        hiringSession: existingDraft,
        hiringDraftBannerDismissed: true,
      })
    })
    const chatEl = await mountNode(<ChatView />)
    await flushMicrotasks()

    const startSuggestionBtn = chatEl.querySelector<HTMLButtonElement>('[data-hiring-suggestion-start]')
    expect(startSuggestionBtn).not.toBeNull()
    await act(async () => {
      startSuggestionBtn!.click()
    })

    const ctxAfterClick = useAppStore.getState().hiringEntryContext
    expect(ctxAfterClick?.source).toBe('passive_suggestion')
    expect(ctxAfterClick?.sourceSessionId).toBe(sid)
    expect(ctxAfterClick?.roleTitle).toBeTruthy()
    expect(ctxAfterClick?.roleIntent).toContain('前端专家')
    expect(useAppStore.getState().hiringDraftBannerDismissed).toBe(false)
    expect(useAppStore.getState().activeView).toBe('hiring')

    // 2. Mount HiringDrawer with existing unfinished draft -> ConflictGate renders immediately with ZERO old Q&A body
    const drawerEl = await mountNode(<HiringDrawer />)
    expect(drawerEl.querySelector('[data-slot="hiring-conflict-gate"]')).not.toBeNull()
    expect(drawerEl.querySelector('[data-hiring-interview-input]')).toBeNull()
    expect(drawerEl.textContent).toContain('林深')
    expect(drawerEl.textContent).toContain('Rust audio reviewer')
    expect(drawerEl.textContent).not.toContain('OLD_QA_SENSITIVE_USER_QUESTION_DO_NOT_FLASH')
    expect(drawerEl.textContent).not.toContain('OLD_QA_SENSITIVE_CANDIDATE_ANSWER_DO_NOT_FLASH')
    const cancelBtn = drawerEl.querySelector<HTMLButtonElement>('[data-hiring-conflict-cancel]')!
    expect(document.activeElement).toBe(cancelBtn)

    // Cancel keeps old draft completely intact & returns to chat
    await act(async () => {
      cancelBtn.click()
    })
    expect(cancelCalls).toBe(0)
    expect(useAppStore.getState().hiringSession?.hiring_id).toBe(existingDraft.hiring_id)
    expect(useAppStore.getState().activeView).toBe('chat')

    // 3. Cold-start async hydration race: hiringSession is initially null when HiringDrawer mounts;
    //    entry context is synchronously captured before clearHiringEntryContext(), old Q&A never flashes.
    await act(async () => {
      root?.unmount()
      root = null
      useAppStore.setState({ hiringSession: null, hiringDraftBannerDismissed: true })
      useAppStore.getState().openHiringWithContext({
        roleIntent: 'Frontend design-system specialist',
        roleTitle: 'Frontend specialist',
        sourceSessionId: sid,
        source: 'passive_suggestion',
      })
    })
    const coldEl = await mountNode(<HiringDrawer />)
    // clearHiringEntryContext ran in mount effect, yet HiringDrawer holds in hydrating state without flashing old Q&A
    expect(useAppStore.getState().hiringEntryContext).toBeNull()
    expect(coldEl.querySelector('[data-slot="hiring-conflict-hydrating"]')).not.toBeNull()
    expect(coldEl.querySelector('[data-hiring-interview-input]')).toBeNull()

    await act(async () => {
      resolveHydrate({ op: 'active_hiring_session', session: existingDraft })
    })
    await flushMicrotasks()
    expect(coldEl.querySelector('[data-slot="hiring-conflict-gate"]')).not.toBeNull()
    expect(coldEl.querySelector('[data-hiring-interview-input]')).toBeNull()
    expect(coldEl.textContent).not.toContain('OLD_QA_SENSITIVE_CANDIDATE_ANSWER_DO_NOT_FLASH')
  })

  it('INV-V46-SEC5-02: Continue resumes old draft cleanly and Replace executes single-flight cancel -> verify cleared -> start (with fail-closed cancel error handling)', async () => {
    const existingDraft = makeHiringSession({ hiring_id: 'hs-sec5-existing' })
    const replacementSession = makeHiringSession({
      hiring_id: 'hs-sec5-new',
      role_intent: 'QA automation lead',
      swap_count: 0,
      current_candidate: {
        ...existingDraft.current_candidate!,
        candidate_id: 'cand-new-1',
        display_name: '周砚',
      },
      interview_turns: [],
    })
    let activeOnDaemon: HiringSessionView | null = existingDraft
    let failNextCancel = false
    const rpcOrder: string[] = []

    const mockClient = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_active_hiring_session') {
          rpcOrder.push('get_active')
          return { op: 'active_hiring_session', session: activeOnDaemon }
        }
        if (req.op === 'get_speech_config') {
          return {
            op: 'speech_config',
            config: {
              tts_enabled: false,
              auto_speak_hiring: false,
              tts_engine: 'apple_speech_synthesizer',
              doubao_tts_resource_id: 'seed_tts30',
              doubao_speaker_id: '',
              doubao_asr_resource_id: '',
              stt_provider_key_states: [],
            } as unknown as Extract<QueryResponse, { op: 'speech_config' }>['config'],
          }
        }
        return { op: 'session_draft', draft: null }
      },
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'cancel_hiring_session') {
          rpcOrder.push(`cancel:${req.reason}`)
          if (failNextCancel) {
            throw new ProtocolErrorException({
              code: 'internal',
              message: 'Cancel failed',
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          activeOnDaemon = null
          return { op: 'hiring_session_closed', hiring_id: req.hiring_id, reason: req.reason }
        }
        if (req.op === 'start_hiring_session') {
          rpcOrder.push(`start:${req.role_intent}`)
          activeOnDaemon = replacementSession
          return { op: 'hiring_session_updated', session: replacementSession }
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    // 1. Continue resumes original interview cleanly
    await act(async () => {
      await useAppStore.getState().setClient(mockClient)
      useAppStore.setState({ hiringSession: existingDraft })
      useAppStore.getState().openHiringWithContext({
        roleIntent: 'QA automation lead',
        roleTitle: 'QA automation lead',
        source: 'passive_suggestion',
      })
    })
    const elContinue = await mountNode(<HiringDrawer />)
    await flushMicrotasks()
    expect(elContinue.querySelector('[data-slot="hiring-conflict-gate"]')).not.toBeNull()
    await act(async () => {
      elContinue.querySelector<HTMLButtonElement>('[data-hiring-conflict-continue]')!.click()
    })
    expect(elContinue.querySelector('[data-slot="hiring-conflict-gate"]')).toBeNull()
    expect(elContinue.querySelector('[data-hiring-interview-input]')).not.toBeNull()
    expect(useAppStore.getState().hiringSession?.hiring_id).toBe('hs-sec5-existing')

    // 2. Replace with failing cancel is fail-closed: does NOT call start_hiring_session and preserves old draft
    failNextCancel = true
    rpcOrder.length = 0
    await act(async () => {
      useAppStore.getState().openHiringWithContext({
        roleIntent: 'QA automation lead',
        roleTitle: 'QA automation lead',
        source: 'passive_suggestion',
      })
    })
    await flushMicrotasks()
    expect(elContinue.querySelector('[data-slot="hiring-conflict-gate"]')).not.toBeNull()
    await act(async () => {
      elContinue.querySelector<HTMLButtonElement>('[data-hiring-conflict-replace]')!.click()
    })
    await flushMicrotasks()
    expect(rpcOrder).toEqual(['cancel:user_cancelled'])
    expect(useAppStore.getState().hiringSession?.hiring_id).toBe('hs-sec5-existing')
    expect(elContinue.querySelector('[data-slot="hiring-conflict-gate"]')).not.toBeNull()

    // 3. Replace succeeds single-flight: cancel('user_cancelled') -> get_active -> start_hiring_session
    failNextCancel = false
    rpcOrder.length = 0
    await act(async () => {
      elContinue.querySelector<HTMLButtonElement>('[data-hiring-conflict-replace]')!.click()
    })
    await flushMicrotasks()
    expect(rpcOrder).toEqual(['cancel:user_cancelled', 'get_active', 'start:QA automation lead'])
    expect(useAppStore.getState().hiringSession?.hiring_id).toBe('hs-sec5-new')
    expect(elContinue.querySelector('[data-slot="hiring-conflict-gate"]')).toBeNull()
    expect(elContinue.querySelector('[data-hiring-interview-input]')).not.toBeNull()
  })

  it('INV-V46-SEC5-03 & INV-V46-SEC5-05: manual HiringDraftStage start routes through ConflictGate, ctx===null stays compatible, startHiringSession conflict refreshes active draft, and 7-locale conflict* keys pass parity & FORBIDDEN_RE', async () => {
    const existingDraft = makeHiringSession({ hiring_id: 'hs-sec5-manual' })
    let refreshCount = 0
    let startCalls = 0
    const readyBackend = {
      backend_id: 'codex-cli',
      display_name: 'Codex',
      available_models: ['gpt-5'],
      ui_status: { primary: 'ready' as const, badge: 'ready', detail: null },
    } as unknown as AgentBackendStatus
    const mockClient = createMockClient({
      query: async (req): Promise<QueryResponse> => {
        if (req.op === 'get_active_hiring_session') {
          refreshCount += 1
          return { op: 'active_hiring_session', session: existingDraft }
        }
        if (req.op === 'get_speech_config') {
          return {
            op: 'speech_config',
            config: {
              tts_enabled: false,
              auto_speak_hiring: false,
              tts_engine: 'apple_speech_synthesizer',
              doubao_tts_resource_id: 'seed_tts30',
              doubao_speaker_id: '',
              doubao_asr_resource_id: '',
              stt_provider_key_states: [],
            } as unknown as Extract<QueryResponse, { op: 'speech_config' }>['config'],
          }
        }
        return { op: 'session_draft', draft: null }
      },
      command: async (req): Promise<CommandResponse> => {
        if (req.op === 'start_hiring_session') {
          startCalls += 1
          throw new ProtocolErrorException({
            code: 'conflict',
            message: 'An unfinished hiring session is already active.',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    // 1. ctx === null preserves w35/v46 behavior (resume banner + HiringDraftStage, NOT conflict gate)
    await act(async () => {
      await useAppStore.getState().setClient(mockClient)
      useAppStore.setState({
        backends: [readyBackend],
        hiringSession: existingDraft,
        hiringDraftBannerDismissed: false,
        hiringEntryContext: null,
      })
    })
    const drawerEl = await mountNode(<HiringDrawer />)
    await flushMicrotasks()
    expect(drawerEl.querySelector('[data-slot="hiring-resume-banner"]')).not.toBeNull()
    expect(drawerEl.querySelector('[data-slot="hiring-conflict-gate"]')).toBeNull()

    // 2. Typing new roleIntent in HiringDraftStage and clicking Start routes through ConflictGate (0 start RPC)
    const intentInput = drawerEl.querySelector<HTMLTextAreaElement>('[data-hiring-role-intent-input]')!
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
      setter?.call(intentInput, 'Security release auditor')
      intentInput.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => {
      drawerEl.querySelector<HTMLButtonElement>('[data-hiring-start-btn]')!.click()
    })
    expect(startCalls).toBe(0)
    expect(drawerEl.querySelector('[data-slot="hiring-conflict-gate"]')).not.toBeNull()
    expect(drawerEl.textContent).toContain('Security release auditor')

    // 3. startHiringSession hitting backend `conflict` automatically calls refreshActiveHiringSession()
    refreshCount = 0
    await act(async () => {
      useAppStore.setState({ hiringSession: null })
      const res = await useAppStore.getState().startHiringSession({ roleIntent: 'Database specialist' })
      expect(res).toBeNull()
    })
    expect(startCalls).toBe(1)
    expect(refreshCount).toBe(1)
    expect(useAppStore.getState().hiringSession?.hiring_id).toBe('hs-sec5-manual')

    // 4. 7-locale parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks for all 8 hiring.conflict* keys
    const allLocales = {
      en: enLocale,
      es: esLocale,
      fr: frLocale,
      ja: jaLocale,
      pt: ptLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
    }
    const latinLocales = new Set(['en', 'es', 'fr', 'pt'])
    const conflictKeys = [
      'conflictTitle',
      'conflictDesc',
      'conflictExistingLabel',
      'conflictExistingMeta',
      'conflictNewLabel',
      'conflictContinueBtn',
      'conflictReplaceBtn',
      'conflictCancelBtn',
    ] as const
    for (const [lang, loc] of Object.entries(allLocales)) {
      for (const k of conflictKeys) {
        const val = loc.hiring[k]
        expect(typeof val === 'string' && val.trim().length > 0, `${lang}.hiring.${k} missing`).toBe(true)
        expect(FORBIDDEN_RE.test(val), `${lang}.hiring.${k} hit FORBIDDEN_RE: ${val}`).toBe(false)
        if (latinLocales.has(lang)) {
          expect(CJK_RE.test(val), `${lang}.hiring.${k} leaked CJK: ${val}`).toBe(false)
        }
      }
      expect(loc.hiring.conflictExistingMeta).toContain('{{candidate}}')
      expect(loc.hiring.conflictExistingMeta).toContain('{{swaps}}')
    }
  })
})
