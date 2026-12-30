// V471-PREAUDIT-UI Regression Suite:
// - §1 B6: POLICY_DENIED_RE precedes NATIVE_PERMISSION_DENIED_RE, strips leading
//   `native_permission_denied:` prefix to surface real backend PolicyDenied detail,
//   preserves pure non-policy native permission denial handling and -32xxx stripping.
// - §2 RC-4 (INV-V47-SEC2-06): Group-chat specialist stale_attempt_epoch / backend_transient
//   notice cards render ZERO Retry button, ZERO Switch engine button, and display
//   errors.staleAttemptNoRetryHint (ZERO ghost "点击重试" / "Click Retry" copy);
//   non-group notices with suppressed Retry (hasAnswerAfterUser === true or absent onRetryTurn)
//   likewise switch to errors.staleAttemptNoRetryHint; valid 1:1 retryable stale_attempt_epoch
//   and INV-V46-SEC3 workspace-modified blind-retry lock remain intact; 7-locale parity.
// - §3 (INV-V47-SEC3-01..04): Eliminates react-virtuoso@4.18.13 Issue #547 NaN poisoning,
//   initialTopMostItemIndex visibility:hidden + sub-pixel 600.4px ResizeObserver deadlock,
//   and remount scroll-anchor bypass across all 5 unmounting main views, short-chat scroll
//   preservation, UnifiedThreadsView same-session re-select, and sidecarOpen collapse.
// - §4 (INV-V47-SEC4-01..04): Guards virtualized upward restore against Commit 1 0px collapse
//   and underestimated-height bottom contact, drives scrollToIndex from handleVirtuosoRangeChanged
//   so Xe never drops Commit 1 calls, isolates single-writer prevTopSeqRef/prevWasVirtualizedRef,
//   and handles cold eviction 0 -> N restoration with zero false hasNewContent.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type {
  CanonicalSessionSnapshot,
  CommandRequest,
  CommandResponse,
  QueryRequest,
  QueryResponse,
  SessionId,
  SessionSummary,
  TimelineEntry,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException, type HexClient } from '@/transport'
import {
  formatProtocolErrorMessage,
  localizeToolReceiptSummary,
  matchSystemRejectionMessage,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import {
  clearSessionScrollAnchors,
  getSessionScrollAnchor,
  recordSessionScrollAnchor,
  useStickToBottom,
} from '@/hooks/useStickToBottom'
import { App } from '@/App'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { ChatMessageList } from '@/components/chat/ChatMessageList'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { StructuredErrorCard } from '@/components/chat/StructuredErrorCard'
import { TooltipProvider } from '@/components/ui/tooltip'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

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

function makeSummary(sid: SessionId, overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    session_id: sid,
    host_id: { kind: 'local_host' },
    title: 'V471 Cure UI Test',
    target: { kind: 'direct_bot', bot_id: 'bot-v471' },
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
    permission_mode: 'workspace_auto',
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
    entries,
    head_seq: headSeq,
    truncated: false,
    active_turns: [],
    active_cua: null,
    context_usage: null,
    proposed_plans: [],
  }
}

function makeMockClient(handlers: {
  query?: (req: QueryRequest) => Promise<QueryResponse>
  command?: (req: CommandRequest) => Promise<CommandResponse>
}): HexClient {
  const base = new DemoTransport({ streamDelayMs: 0 })
  return {
    mode: 'tauri',
    query: handlers.query ?? ((req) => base.query(req)),
    command:
      handlers.command ??
      (async (req) => {
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported command ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }),
    subscribe: async (topic) => ({
      subscriptionId: 'sub-v471',
      topic,
      getCurrentSubscriptionId: () => 'sub-v471',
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
  vi.restoreAllMocks()
  clearSessionScrollAnchors()
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
    useAppStore.setState({
      activeView: 'chat',
      sidecarOpen: false,
      unifiedThreadsOpen: false,
      unifiedThreads: [],
      sessionErrors: {},
      sessionDeepOpPending: null,
      toasts: [],
    })
  })
})

describe('V471-PREAUDIT-UI §1 B6: PolicyDenied precedence over native_permission_denied', () => {
  it('surfaces real backend PolicyDenied detail for both native_permission_denied-prefixed and unprefixed inputs while keeping pure native denial and -32xxx stripping intact', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    // 1. Prefixed native_permission_denied + PolicyDenied -> PolicyDenied wins & surfaces localized detail + safe next step
    const prefixed = matchSystemRejectionMessage(
      'native_permission_denied: PolicyDenied: Workspace permission boundary',
    )
    expect(prefixed).not.toBeNull()
    expect(prefixed!.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(prefixed!.reason).toBe(zhCnLocale.errors.policyDeniedWorkspaceBoundary)
    expect(prefixed!.reason).not.toContain('Workspace permission boundary')
    expect(prefixed!.reason).toContain('受控审批')
    expect(prefixed!.rawCode).toBe('policy_hard_refusal')

    // 2. Lowercase snake_case prefixed policy_denied also surfaces localized detail
    const snakePrefixed = matchSystemRejectionMessage(
      'native_permission_denied: policy_denied: read-only linked repo',
    )
    expect(snakePrefixed).not.toBeNull()
    expect(snakePrefixed!.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(snakePrefixed!.reason).toBe(zhCnLocale.errors.policyDeniedReadOnlyLinkedWorkspace)
    expect(snakePrefixed!.reason).not.toContain('read-only linked repo')

    // 3. Unprefixed PolicyDenied & Blocked by workspace policy
    const unprefixed = matchSystemRejectionMessage('PolicyDenied: Linked repo is read-only')
    expect(unprefixed).not.toBeNull()
    expect(unprefixed!.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(unprefixed!.reason).toBe(zhCnLocale.errors.policyDeniedReadOnlyLinkedWorkspace)
    expect(unprefixed!.reason).not.toContain('Linked repo is read-only')

    const blockedByPolicy = matchSystemRejectionMessage(
      'native_permission_denied: Blocked by workspace policy: outside workspace root',
    )
    expect(blockedByPolicy).not.toBeNull()
    expect(blockedByPolicy!.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(blockedByPolicy!.reason).toBe(zhCnLocale.errors.policyDeniedWorkspaceBoundary)
    expect(blockedByPolicy!.reason).not.toContain('outside workspace root')

    // 4. Bare PolicyDenied without detail falls back to errors.policyDeniedHint
    const barePolicy = matchSystemRejectionMessage('native_permission_denied: PolicyDenied:')
    expect(barePolicy).not.toBeNull()
    expect(barePolicy!.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(barePolicy!.reason).toBe(zhCnLocale.errors.policyDeniedHint)

    // 5. Pure non-policy native_permission_denied still formats cleanly
    const pureNative = matchSystemRejectionMessage('native_permission_denied')
    expect(pureNative).not.toBeNull()
    expect(pureNative!.title).toBe(zhCnLocale.errors.nativePermissionDeniedTitle)
    expect(pureNative!.reason).toBe(zhCnLocale.errors.nativePermissionDeniedHint)

    const nonPolicyNative = matchSystemRejectionMessage(
      'native_permission_denied: OS sandbox declined directory access',
    )
    expect(nonPolicyNative).not.toBeNull()
    expect(nonPolicyNative!.title).toBe(zhCnLocale.errors.nativePermissionDeniedTitle)
    expect(nonPolicyNative!.reason).toBe(zhCnLocale.errors.nativePermissionDeniedHint)

    // 6. -32xxx JSON-RPC error codes remain stripped in all helpers
    const rpcPrefixed = matchSystemRejectionMessage(
      'JSON-RPC error -32003: native_permission_denied: PolicyDenied: Workspace permission boundary',
    )
    expect(rpcPrefixed).not.toBeNull()
    expect(rpcPrefixed!.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(rpcPrefixed!.reason).toBe(zhCnLocale.errors.policyDeniedWorkspaceBoundary)
    expect(rpcPrefixed!.reason).not.toContain('-32003')
    expect(rpcPrefixed!.reason).not.toContain('Workspace permission boundary')

    const rpcInner = localizeToolReceiptSummary(
      'native_permission_denied: PolicyDenied: RPC error (-32603): Workspace permission boundary',
      { toolName: 'native_permission_denied', failed: true },
    )
    expect(rpcInner).toContain(zhCnLocale.errors.policyDeniedTitle)
    expect(rpcInner).toContain(zhCnLocale.errors.policyDeniedWorkspaceBoundary)
    expect(rpcInner).not.toContain('-32603')
    expect(rpcInner).not.toContain('Workspace permission boundary')

    // 7. parseStructuredChatError with identical message & details does not duplicate PolicyDenied detail
    const parsed = parseStructuredChatError({
      code: 'policy_hard_refusal',
      message: 'native_permission_denied: PolicyDenied: Workspace permission boundary',
      details: 'native_permission_denied: PolicyDenied: Workspace permission boundary',
    })
    expect(parsed.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(parsed.reason).toBe(zhCnLocale.errors.policyDeniedWorkspaceBoundary)
    expect(parsed.reason).not.toContain('Workspace permission boundary')

    // 8. RichToolReceiptCard surfaces PolicyDenied title & localized guidance on separate lines instead of generic nativePermissionDeniedTitle
    const receipt: ToolReceiptSummary = {
      call_id: 'call-b6-1',
      tool_name: 'native_permission_denied',
      tier: 'write_or_command_card',
      status: 'failed',
      summary: 'PolicyDenied: Workspace permission boundary',
      affected_target: null,
    }
    const cardEl = await mountNode(
      <RichToolReceiptCard receipt={receipt} turnId="turn-b6" sessionId="sess-b6" forcedExpanded />,
    )
    expect(cardEl.textContent).toContain(zhCnLocale.errors.policyDeniedTitle)
    expect(cardEl.textContent).toContain(zhCnLocale.errors.policyDeniedWorkspaceBoundary)
    expect(cardEl.textContent).not.toContain('Workspace permission boundary')
    expect(cardEl.textContent).not.toContain(zhCnLocale.errors.nativePermissionDeniedTitle)
    expect(cardEl.querySelector('[data-tool-system-rejection-title]')?.textContent).toBe(
      zhCnLocale.errors.policyDeniedTitle,
    )
    expect(cardEl.querySelector('[data-tool-system-rejection-reason]')?.textContent).toBe(
      zhCnLocale.errors.policyDeniedWorkspaceBoundary,
    )
    expect(cardEl.querySelector('[data-slot="tool-technical-details"]')).toBeNull()

    // 9. Toast formatting keeps errors.policyDeniedTitle for prefixed PolicyDenied
    const toast = formatProtocolErrorMessage({
      code: 'policy_hard_refusal',
      message: 'native_permission_denied: PolicyDenied: Workspace permission boundary',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(toast).toBe(zhCnLocale.errors.policyDeniedTitle)
  })
})

describe('V471-PREAUDIT-UI §2 RC-4 (INV-V47-SEC2-06): Ghost retry & group specialist notice card cure', () => {
  it('group-chat specialist stale_attempt_epoch notice renders ZERO Retry, ZERO Switch engine, and displays staleAttemptNoRetryHint with zero ghost retry copy', async () => {
    const sid = 'sess-group-rc4'
    const userEntry: TimelineEntry = {
      session_id: sid,
      seq: 1,
      timestamp_ms: 1_700_000_001_000,
      kind: { kind: 'user_message', text: 'Coordinate specialists', mentions: [], attachments: [], reply_to: null },
    }
    const specialistNotice: TimelineEntry = {
      session_id: sid,
      seq: 2,
      timestamp_ms: 1_700_000_002_000,
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'stale_attempt_epoch',
        message: '[声台四七画面] stale_attempt_epoch',
      },
    }
    const specialistTransientNotice: TimelineEntry = {
      session_id: sid,
      seq: 3,
      timestamp_ms: 1_700_000_003_000,
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'backend_unavailable',
        message: '[声台四七验收] backend_transient:codex_cli:gpt-5-codex',
      },
    }

    await act(async () => {
      await i18n.changeLanguage('zh-CN')
      useAppStore.setState({
        activeSessionId: sid,
        sessions: [makeSummary(sid, { target: { kind: 'group_chat', group_id: 'grp-rc4' } })],
        snapshots: {
          [sid]: makeSnapshot(sid, [userEntry, specialistNotice, specialistTransientNotice], {
            target: { kind: 'group_chat', group_id: 'grp-rc4' },
          }),
        },
        sessionErrors: {},
      })
    })

    const elZh = await mountNode(
      <div>
        <ChatMessageItem
          entry={specialistNotice}
          sessionId={sid}
          isGroupChat={true}
          isGroupedContinuation={false}
          spacingClass=""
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
        />
        <ChatMessageItem
          entry={specialistTransientNotice}
          sessionId={sid}
          isGroupChat={true}
          isGroupedContinuation={false}
          spacingClass=""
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
        />
      </div>,
    )

    const cards = elZh.querySelectorAll('[data-structured-error-card="true"]')
    expect(cards).toHaveLength(2)

    // Zero Retry & zero Switch engine buttons on both specialist cards
    expect(elZh.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    expect(elZh.querySelector('[data-error-primary-action="retry_last_turn"]')).toBeNull()
    expect(elZh.querySelector('[data-error-secondary-action="switch_backend"]')).toBeNull()
    expect(elZh.querySelector('[data-error-primary-action="switch_backend"]')).toBeNull()
    expect(elZh.textContent).not.toContain('切换引擎')
    expect(elZh.textContent).not.toContain('点击重试')
    expect(elZh.textContent).not.toContain('Click Retry')

    const staleReasonZh = cards[0].querySelector('[data-structured-error-reason]')?.textContent ?? ''
    expect(staleReasonZh).toBe(zhCnLocale.errors.staleAttemptNoRetryHint)
    expect(cards[0].querySelector('[data-structured-error-bot]')?.textContent).toBe('声台四七画面')

    // Verify English locale as well
    await act(async () => {
      await i18n.changeLanguage('en')
    })
    const staleReasonEn = cards[0].querySelector('[data-structured-error-reason]')?.textContent ?? ''
    expect(staleReasonEn).toBe(enLocale.errors.staleAttemptNoRetryHint)
    expect(elZh.textContent).not.toContain('Click Retry')
    expect(elZh.textContent).not.toContain('Switch engine')
  })

  it('non-group notice with suppressed Retry (hasAnswerAfterUser === true or absent onRetryTurn) displays staleAttemptNoRetryHint with zero ghost retry copy', async () => {
    const sid = 'sess-direct-answered'
    const userEntry: TimelineEntry = {
      session_id: sid,
      seq: 1,
      timestamp_ms: 1_700_000_001_000,
      kind: { kind: 'user_message', text: 'Inspect files', mentions: [], attachments: [], reply_to: null },
    }
    const answerEntry: TimelineEntry = {
      session_id: sid,
      seq: 2,
      timestamp_ms: 1_700_000_002_000,
      kind: {
        kind: 'assistant_message',
        turn_id: 'turn-ans',
        bot_id: 'bot-v471',
        attempt_epoch: 2,
        backend_id: 'codex_cli',
        model_id: 'gpt-5-codex',
        text: 'Already answered on newer epoch.',
        tool_receipts: [],
      },
    }
    const staleNotice: TimelineEntry = {
      session_id: sid,
      seq: 3,
      timestamp_ms: 1_700_000_003_000,
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'stale_attempt_epoch',
        message: 'stale_attempt_epoch',
      },
    }

    await act(async () => {
      await i18n.changeLanguage('zh-CN')
      useAppStore.setState({
        activeSessionId: sid,
        sessions: [makeSummary(sid)],
        snapshots: { [sid]: makeSnapshot(sid, [userEntry, answerEntry, staleNotice]) },
        sessionErrors: {},
      })
    })

    // 1. ChatMessageItem with hasAnswerAfterUser === true -> Retry hidden, noRetryHint shown
    const elAnswered = await mountNode(
      <ChatMessageItem
        entry={staleNotice}
        sessionId={sid}
        isGroupChat={false}
        isGroupedContinuation={false}
        spacingClass=""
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
    expect(elAnswered.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    expect(elAnswered.querySelector('[data-error-primary-action="retry_last_turn"]')).toBeNull()
    expect(elAnswered.querySelector('[data-structured-error-reason]')?.textContent).toBe(
      zhCnLocale.errors.staleAttemptNoRetryHint,
    )
    expect(elAnswered.textContent).not.toContain('点击重试')

    // 2. Direct StructuredErrorCard with absent onRetryTurn (even if canRetryTurn === true) -> Retry hidden, noRetryHint shown
    const staleModel = parseStructuredChatError({
      code: 'stale_attempt_epoch',
      message: 'stale_attempt_epoch',
    })
    const elNoHandler = await mountNode(
      <StructuredErrorCard
        model={staleModel}
        canRetryTurn={true}
        onAction={() => {}}
      />,
    )
    expect(elNoHandler.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    expect(elNoHandler.querySelector('[data-error-primary-action="retry_last_turn"]')).toBeNull()
    expect(elNoHandler.querySelector('[data-structured-error-reason]')?.textContent).toBe(
      zhCnLocale.errors.staleAttemptNoRetryHint,
    )
    expect(elNoHandler.textContent).not.toContain('点击重试')

    // 3. Direct StructuredErrorCard with canRetryTurn === false -> Retry hidden, noRetryHint shown
    await act(async () => {
      await i18n.changeLanguage('en')
    })
    const staleModelEn = parseStructuredChatError({
      code: 'stale_attempt_epoch',
      message: 'stale_attempt_epoch',
    })
    const elDisabled = await mountNode(
      <StructuredErrorCard
        model={staleModelEn}
        canRetryTurn={false}
        onAction={() => {}}
        onRetryTurn={() => {}}
      />,
    )
    expect(elDisabled.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    expect(elDisabled.querySelector('[data-structured-error-reason]')?.textContent).toBe(
      enLocale.errors.staleAttemptNoRetryHint,
    )
    expect(elDisabled.textContent).not.toContain('Click Retry')
  })

  it('preserves valid 1:1 retryable stale_attempt_epoch behavior and keeps INV-V46-SEC3 workspace-modified blind-retry suppression intact', async () => {
    const sid = 'sess-direct-retryable'
    const retrySpy = vi.fn(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'retry_last_turn') {
        return { op: 'message_accepted', session_id: sid, user_entry_seq: 1, dispatched_turn_ids: ['turn-retried'] }
      }
      throw new ProtocolErrorException({
        code: 'unsupported',
        message: `Unexpected ${req.op}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    })

    const userEntry: TimelineEntry = {
      session_id: sid,
      seq: 1,
      timestamp_ms: 1_700_000_001_000,
      kind: { kind: 'user_message', text: 'Run check', mentions: [], attachments: [], reply_to: null },
    }
    const staleNotice: TimelineEntry = {
      session_id: sid,
      seq: 2,
      timestamp_ms: 1_700_000_002_000,
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'stale_attempt_epoch',
        message: 'stale_attempt_epoch',
      },
    }

    await act(async () => {
      await i18n.changeLanguage('zh-CN')
      await useAppStore.getState().setClient(makeMockClient({ command: retrySpy }))
      useAppStore.setState({
        activeSessionId: sid,
        sessions: [makeSummary(sid)],
        snapshots: { [sid]: makeSnapshot(sid, [userEntry, staleNotice]) },
        sessionErrors: {},
      })
    })

    const elRetryable = await mountNode(
      <ChatMessageItem
        entry={staleNotice}
        sessionId={sid}
        isGroupChat={false}
        isGroupedContinuation={false}
        spacingClass=""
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

    const retryBtn = elRetryable.querySelector<HTMLButtonElement>('[data-retry-last-turn-btn]')
    expect(retryBtn).not.toBeNull()
    expect(elRetryable.querySelector('[data-error-secondary-action="switch_backend"]')).not.toBeNull()
    expect(elRetryable.querySelector('[data-structured-error-reason]')?.textContent).toBe(
      zhCnLocale.errors.staleAttemptHint,
    )

    await act(async () => {
      retryBtn!.click()
    })
    expect(retrySpy).toHaveBeenCalledWith(expect.objectContaining({ op: 'retry_last_turn', session_id: sid }))

    // INV-V46-SEC3: Workspace-modified failure still suppresses blind retry & never shows ghost retry hint
    const modifiedNotice: TimelineEntry = {
      session_id: sid,
      seq: 3,
      timestamp_ms: 1_700_000_003_000,
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'stale_attempt_epoch',
        message: 'Turn failed after modifying workspace files (2): src/a.ts, src/b.ts',
      },
    }
    const siblingStaleNotice: TimelineEntry = {
      session_id: sid,
      seq: 4,
      timestamp_ms: 1_700_000_004_000,
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'stale_attempt_epoch',
        message: 'stale_attempt_epoch',
      },
    }
    await act(async () => {
      useAppStore.setState({
        snapshots: { [sid]: makeSnapshot(sid, [userEntry, modifiedNotice, siblingStaleNotice]) },
      })
    })

    const elModified = await mountNode(
      <div>
        <ChatMessageItem
          entry={modifiedNotice}
          sessionId={sid}
          isGroupChat={false}
          isGroupedContinuation={false}
          spacingClass=""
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
        />
        <ChatMessageItem
          entry={siblingStaleNotice}
          sessionId={sid}
          isGroupChat={false}
          isGroupedContinuation={false}
          spacingClass=""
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
        />
      </div>,
    )

    expect(elModified.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    expect(elModified.querySelector('[data-error-primary-action="retry_last_turn"]')).toBeNull()
    expect(elModified.textContent).not.toContain('点击重试')
    expect(elModified.textContent).toContain(zhCnLocale.errors.staleAttemptNoRetryHint)
  })

  it('defines errors.staleAttemptNoRetryHint across all 7 locales with zero FORBIDDEN_RE hits and zero CJK leaks in Latin locales', () => {
    const allLocales: Record<string, { errors: Record<string, string> }> = {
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
      const hint = loc.errors.staleAttemptNoRetryHint
      expect(typeof hint, `${lang}.errors.staleAttemptNoRetryHint must be string`).toBe('string')
      expect(hint.trim().length, `${lang}.errors.staleAttemptNoRetryHint must be non-empty`).toBeGreaterThan(0)
      expect(hint, `${lang} no-retry hint must differ from retryable hint`).not.toBe(loc.errors.staleAttemptHint)
      expect(FORBIDDEN_RE.test(hint), `${lang} hit FORBIDDEN_RE: ${hint}`).toBe(false)
      if (latinLocales.has(lang)) {
        expect(CJK_RE.test(hint), `${lang} leaked CJK: ${hint}`).toBe(false)
      }
      expect(hint).not.toMatch(/Click Retry|点击重试|點擊重試/i)
    }
  })
})

const SAFARI_WKWEBVIEW_UA =
  'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15'

function makeLongTimelineEntries(sid: SessionId, count: number): TimelineEntry[] {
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
              text: `Turn ${i} user prompt for Virtuoso preaudit`,
              attachments: [],
              mentions: [],
              reply_to: null,
            }
          : {
              kind: 'assistant_message',
              turn_id: `turn-sec3-${i}`,
              bot_id: 'bot-v471',
              attempt_epoch: 1,
              backend_id: 'codex_cli',
              model_id: 'gpt-5-codex',
              text: `Turn ${i} assistant response body`,
              tool_receipts: [],
            },
    })
  }
  return out
}

async function flushUi(sim?: RealBrowserLayoutSimController): Promise<void> {
  await act(async () => {
    sim?.triggerResizeObservers()
    await Promise.resolve()
    await new Promise((resolve) => setTimeout(resolve, 25))
    sim?.triggerResizeObservers()
    await Promise.resolve()
    await new Promise((resolve) => setTimeout(resolve, 25))
  })
}

function assertVirtuosoHealthy(container: HTMLElement, contextLabel: string): void {
  const listEl = container.querySelector<HTMLElement>('[data-slot="chat-message-list"]')
  expect(listEl, `${contextLabel}: chat-message-list must mount`).not.toBeNull()
  expect(listEl?.getAttribute('data-virtualized'), `${contextLabel}: must be virtualized`).toBe('true')

  const scroller = container.querySelector<HTMLElement>('[data-virtuoso-scroller]')
  expect(scroller, `${contextLabel}: [data-virtuoso-scroller] must mount`).not.toBeNull()
  const scrollerHeightRaw = scroller?.style.height ?? ''
  expect(scrollerHeightRaw, `${contextLabel}: scroller height must not contain NaN`).not.toContain('NaN')
  const parsedHeight = Number.parseFloat(scrollerHeightRaw)
  expect(
    Number.isFinite(parsedHeight) && parsedHeight > 0,
    `${contextLabel}: scroller height must be > 0, got "${scrollerHeightRaw}"`,
  ).toBe(true)

  const itemList = container.querySelector<HTMLElement>('[data-testid="virtuoso-item-list"]')
  expect(itemList, `${contextLabel}: [data-testid="virtuoso-item-list"] must mount`).not.toBeNull()
  expect(itemList?.style.visibility, `${contextLabel}: item list must never lock in visibility:hidden`).not.toBe('hidden')
  expect(itemList?.style.paddingBottom, `${contextLabel}: paddingBottom must not be NaN`).not.toContain('NaN')
  expect(itemList?.style.paddingTop, `${contextLabel}: paddingTop must not be NaN`).not.toContain('NaN')

  const bubbles = container.querySelectorAll('[data-message-seq], [data-entry-seq], [data-index]')
  expect(bubbles.length, `${contextLabel}: message bubbles must render immediately`).toBeGreaterThan(0)
}

interface RealBrowserLayoutSimController {
  setViewportHeight: (h: number) => void
  setOverrideScrollHeight: (h: number | null) => void
  triggerResizeObservers: () => void
  restore: () => void
}

/**
 * Simulates macOS WKWebView layout geometry in HappyDOM so react-virtuoso executes its real-browser
 * `customScrollParent` measurement, ResizeObserver, sub-pixel scroll clamping, and item virtualization
 * codepaths with `isTestDom === false`.
 */
function installRealBrowserLayoutSim(initialViewportHeight = 600): RealBrowserLayoutSimController {
  let viewportHeight = initialViewportHeight
  let overrideScrollHeight: number | null = null

  const uaSpy = vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue(SAFARI_WKWEBVIEW_UA)
  const OriginalResizeObserver = globalThis.ResizeObserver
  const origOffsetParentDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetParent')
  const origOffsetHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
  const origClientHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
  const origScrollHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollHeight')
  const origScrollTopDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollTop')
  const origGetBoundingClientRect = HTMLElement.prototype.getBoundingClientRect
  const origScrollTo = HTMLElement.prototype.scrollTo
  const origGetComputedStyle = window.getComputedStyle

  window.getComputedStyle = ((el: Element, pseudo?: string | null) => {
    const cs = origGetComputedStyle.call(window, el, pseudo)
    return new Proxy(cs, {
      get(target, prop, receiver) {
        const val = Reflect.get(target, prop, receiver)
        if ((prop === 'rowGap' || prop === 'columnGap') && (val === '' || val === undefined)) {
          return 'normal'
        }
        return typeof val === 'function' ? val.bind(target) : val
      },
    })
  }) as typeof window.getComputedStyle

  const scrollTopByEl = new WeakMap<HTMLElement, number>()
  const instances = new Set<{ cb: ResizeObserverCallback; targets: Set<Element> }>()

  const resolveScrollHeight = (el: HTMLElement): number => {
    if (el.getAttribute('data-slot') === 'chat-scroll-region') {
      if (overrideScrollHeight !== null) return overrideScrollHeight
      const virtScroller = el.querySelector<HTMLElement>('[data-virtuoso-scroller]')
      const parsed = virtScroller ? Number.parseFloat(virtScroller.style.height || '') : Number.NaN
      return Number.isFinite(parsed) && parsed > 0 ? parsed : 3600
    }
    const h = Number.parseFloat(el.style.height || '')
    if (Number.isFinite(h) && h > 0) return h
    return 0
  }

  const clampRegionScrollTop = (el: HTMLElement, next: number): number => {
    const maxTop = Math.max(0, resolveScrollHeight(el) - viewportHeight)
    return Math.max(0, Math.min(maxTop, next))
  }

  const fireRecord = (rec: { cb: ResizeObserverCallback; targets: Set<Element> }) => {
    const entries: ResizeObserverEntry[] = Array.from(rec.targets).map((target) => {
      const rect = target.getBoundingClientRect()
      return {
        target,
        contentRect: rect,
        borderBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
        contentBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
        devicePixelContentBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
      } as ResizeObserverEntry
    })
    if (entries.length > 0) {
      rec.cb(entries, {} as ResizeObserver)
    }
  }

  class SimResizeObserver implements ResizeObserver {
    private readonly record: { cb: ResizeObserverCallback; targets: Set<Element> }

    constructor(cb: ResizeObserverCallback) {
      this.record = { cb, targets: new Set() }
      instances.add(this.record)
    }

    observe(target: Element): void {
      this.record.targets.add(target)
    }

    unobserve(target: Element): void {
      this.record.targets.delete(target)
    }

    disconnect(): void {
      this.record.targets.clear()
      instances.delete(this.record)
    }
  }

  Object.defineProperty(globalThis, 'ResizeObserver', {
    value: SimResizeObserver,
    configurable: true,
    writable: true,
  })

  Object.defineProperty(HTMLElement.prototype, 'offsetParent', {
    configurable: true,
    get(this: HTMLElement) {
      return this.parentElement ?? document.body
    },
  })

  Object.defineProperty(HTMLElement.prototype, 'offsetHeight', {
    configurable: true,
    get(this: HTMLElement) {
      if (this.getAttribute('data-slot') === 'chat-scroll-region') return viewportHeight
      if (this.hasAttribute('data-index')) return 120
      const h = Number.parseFloat(this.style.height || '')
      if (Number.isFinite(h) && h > 0) return h
      return origOffsetHeightDesc?.get ? Number(origOffsetHeightDesc.get.call(this)) : 0
    },
  })

  Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get(this: HTMLElement) {
      if (this.getAttribute('data-slot') === 'chat-scroll-region') return viewportHeight
      return origClientHeightDesc?.get ? Number(origClientHeightDesc.get.call(this)) : 0
    },
  })

  Object.defineProperty(HTMLElement.prototype, 'scrollHeight', {
    configurable: true,
    get(this: HTMLElement) {
      if (this.getAttribute('data-slot') === 'chat-scroll-region') return resolveScrollHeight(this)
      return origScrollHeightDesc?.get ? Number(origScrollHeightDesc.get.call(this)) : 0
    },
  })

  Object.defineProperty(HTMLElement.prototype, 'scrollTop', {
    configurable: true,
    get(this: HTMLElement) {
      if (this.getAttribute('data-slot') === 'chat-scroll-region') {
        return scrollTopByEl.get(this) ?? 0
      }
      return origScrollTopDesc?.get ? Number(origScrollTopDesc.get.call(this)) : 0
    },
    set(this: HTMLElement, next: number) {
      if (this.getAttribute('data-slot') === 'chat-scroll-region') {
        scrollTopByEl.set(this, clampRegionScrollTop(this, Number(next)))
        return
      }
      origScrollTopDesc?.set?.call(this, next)
    },
  })

  HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect(this: HTMLElement): DOMRect {
    if (this.getAttribute('data-slot') === 'chat-scroll-region') {
      return {
        x: 0,
        y: 0,
        top: 0,
        left: 0,
        width: 800,
        height: viewportHeight,
        right: 800,
        bottom: viewportHeight,
        toJSON: () => ({}),
      } as DOMRect
    }
    const region = this.closest<HTMLElement>('[data-slot="chat-scroll-region"]')
    if (region) {
      const topOffset = -(scrollTopByEl.get(region) ?? 0)
      const h = this.hasAttribute('data-index')
        ? 120
        : this.hasAttribute('data-virtuoso-scroller') || this.getAttribute('data-viewport-type') === 'window'
          ? resolveScrollHeight(region)
          : 120
      return {
        x: 0,
        y: topOffset,
        top: topOffset,
        left: 0,
        width: 800,
        height: h,
        right: 800,
        bottom: topOffset + h,
        toJSON: () => ({}),
      } as DOMRect
    }
    return origGetBoundingClientRect.call(this)
  }

  HTMLElement.prototype.scrollTo = function scrollTo(
    this: HTMLElement,
    arg?: ScrollToOptions | number,
    y?: number,
  ): void {
    if (this.getAttribute('data-slot') === 'chat-scroll-region') {
      const prev = scrollTopByEl.get(this) ?? 0
      const targetTop = typeof arg === 'number' ? (y ?? 0) : (arg?.top ?? prev)
      const next = clampRegionScrollTop(this, targetTop)
      scrollTopByEl.set(this, next)
      // Match WKWebView: clamping back to the exact same sub-pixel scrollTop emits 0 scroll events.
      if (next !== prev) {
        this.dispatchEvent(new Event('scroll', { bubbles: true }))
      }
      return
    }
    if (typeof origScrollTo === 'function') {
      if (typeof arg === 'number') {
        origScrollTo.call(this, arg, y ?? 0)
      } else {
        ;(origScrollTo as (this: HTMLElement, options?: ScrollToOptions) => void).call(this, arg)
      }
    }
  } as typeof HTMLElement.prototype.scrollTo

  return {
    setViewportHeight: (h: number) => {
      viewportHeight = h
    },
    setOverrideScrollHeight: (h: number | null) => {
      overrideScrollHeight = h
    },
    triggerResizeObservers: () => {
      for (const rec of instances) {
        fireRecord(rec)
      }
    },
    restore: () => {
      uaSpy.mockRestore()
      Object.defineProperty(globalThis, 'ResizeObserver', {
        value: OriginalResizeObserver,
        configurable: true,
        writable: true,
      })
      if (origOffsetParentDesc) Object.defineProperty(HTMLElement.prototype, 'offsetParent', origOffsetParentDesc)
      else delete (HTMLElement.prototype as { offsetParent?: unknown }).offsetParent
      if (origOffsetHeightDesc) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeightDesc)
      if (origClientHeightDesc) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeightDesc)
      if (origScrollHeightDesc) Object.defineProperty(HTMLElement.prototype, 'scrollHeight', origScrollHeightDesc)
      if (origScrollTopDesc) Object.defineProperty(HTMLElement.prototype, 'scrollTop', origScrollTopDesc)
      HTMLElement.prototype.getBoundingClientRect = origGetBoundingClientRect
      HTMLElement.prototype.scrollTo = origScrollTo
      window.getComputedStyle = origGetComputedStyle
    },
  }
}

describe('V471-PREAUDIT-UI §3 (INV-V47-SEC3-01..04): Virtuoso NaN/subpixel deadlock & remount anchor cure', () => {
  it('INV-V47-SEC3-01: real Safari/WKWebView UA 30-message chat survives usage unmount -> Cmd+1 remount with finite scroller height, zero visibility:hidden, zero NaN, and immediate bubbles', async () => {
    const sim = installRealBrowserLayoutSim(600)
    const sid = 'sess-sec3-01'
    const entries = makeLongTimelineEntries(sid, 30)

    try {
      await act(async () => {
        await i18n.changeLanguage('zh-CN')
        useAppStore.setState({
          activeView: 'chat',
          activeSessionId: sid,
          sessions: [makeSummary(sid, { title: 'Long Chat Sec3-01', last_seq: 30 })],
          snapshots: { [sid]: makeSnapshot(sid, entries, { title: 'Long Chat Sec3-01' }) },
          sessionErrors: {},
        })
      })

      const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
      await flushUi(sim)
      assertVirtuosoHealthy(el, 'initial mount')

      // Switch to usage (completely unmounts ChatView / ChatMessageList / Virtuoso)
      await act(async () => {
        useAppStore.getState().setActiveView('usage')
      })
      await flushUi(sim)
      expect(el.querySelector('[data-slot="chat-message-list"]')).toBeNull()

      // Press Cmd+1 to return to chat view (remounts ChatView / Virtuoso from Frame 0)
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', { key: '1', metaKey: true, bubbles: true }))
      })
      await flushUi(sim)
      expect(useAppStore.getState().activeView).toBe('chat')
      assertVirtuosoHealthy(el, 'post usage -> Cmd+1 remount')
    } finally {
      sim.restore()
    }
  })

  it('INV-V47-SEC3-02: real browser UA + sub-pixel 600.4px viewport + competing ResizeObserver preserves at-bottom and scrolled-up (topIndex=8) remounts with zero blank screen or anchor corruption', async () => {
    const sim = installRealBrowserLayoutSim(600.4)
    const sidBottom = 'sess-sec3-02-bottom'
    const sidUp = 'sess-sec3-02-up'
    const entriesBottom = makeLongTimelineEntries(sidBottom, 30)
    const entriesUp = makeLongTimelineEntries(sidUp, 30)

    function VirtualizedHostHarness({
      sid,
      entries,
      visible,
    }: {
      sid: SessionId
      entries: TimelineEntry[]
      visible: boolean
    }) {
      if (!visible) return <div data-unmounted-placeholder />
      return <VirtualizedChatPane sid={sid} entries={entries} />
    }

    function VirtualizedChatPane({ sid, entries }: { sid: SessionId; entries: TimelineEntry[] }) {
      const { scrollRef, isAtBottom, onScroll, onWheel } = useStickToBottom([entries.length], 48, sid)
      return (
        <div
          ref={scrollRef}
          data-slot="chat-scroll-region"
          data-is-at-bottom={String(isAtBottom)}
          onScroll={onScroll}
          onWheel={onWheel}
          style={{ height: '600.4px', overflowY: 'auto' }}
        >
          <ChatMessageList
            entries={entries}
            sessionId={sid}
            isGroupChat={false}
            bots={[]}
            resolveBotAvatar={() => undefined}
            backendDisplayName={(id) => id}
            forcedExpandedCalls={{}}
            highlightedCallId={null}
            resolvingToolApprovalId={null}
            onReply={() => {}}
            hostIsAtBottom={isAtBottom}
          />
        </div>
      )
    }

    try {
      // Case A: At-bottom session under sub-pixel 600.4px viewport + ResizeObserver competing growth
      sim.setOverrideScrollHeight(3600)
      const elA = await mountNode(<VirtualizedHostHarness sid={sidBottom} entries={entriesBottom} visible={true} />)
      await flushUi(sim)
      assertVirtuosoHealthy(elA, 'Case A initial')

      // Unmount (simulating view switch)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedHostHarness sid={sidBottom} entries={entriesBottom} visible={false} />
          </TooltipProvider>,
        )
      })
      expect(elA.querySelector('[data-slot="chat-message-list"]')).toBeNull()

      // Remount at bottom, fire competing ResizeObserver height growth to 3600 under 600.4px sub-pixel
      // clamping (maxTop = 2999.6 -> Virtuoso Math.ceil(2999.6) = 3000 clamps back to 2999.6 with 0 scroll events)
      sim.setOverrideScrollHeight(3480)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedHostHarness sid={sidBottom} entries={entriesBottom} visible={true} />
          </TooltipProvider>,
        )
      })
      const regionA2 = elA.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      await act(async () => {
        sim.setOverrideScrollHeight(3600)
        sim.triggerResizeObservers()
      })
      await flushUi(sim)
      assertVirtuosoHealthy(elA, 'Case A remount + sub-pixel ResizeObserver')
      // Sub-pixel maxTop = 3600 - 600.4 = 2999.6 (clamped without deadlocking Virtuoso)
      expect(regionA2.scrollTop).toBeCloseTo(2999.6, 1)

      // Case B: Scrolled-up session (topIndex = 8, topSeq = 9) survives unmount/remount + ResizeObserver without snapping to bottom or rangeChanged(0) pollution
      sim.setOverrideScrollHeight(3600)
      recordSessionScrollAnchor(sidUp, {
        scrollTop: 960,
        isAtBottom: false,
        topIndex: 8,
        topSeq: 9,
      })

      const elB = await mountNode(<VirtualizedHostHarness sid={sidUp} entries={entriesUp} visible={true} />)
      await flushUi(sim)
      const regionB1 = elB.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      const scrollTopBeforeGrowth = regionB1.scrollTop
      await act(async () => {
        // Competing ResizeObserver fires height growth while scrolled up -> MUST NOT steal scroll-to-bottom!
        sim.setOverrideScrollHeight(3840)
        sim.triggerResizeObservers()
      })
      await flushUi(sim)
      assertVirtuosoHealthy(elB, 'Case B scrolled-up mount + ResizeObserver')
      expect(regionB1.getAttribute('data-is-at-bottom')).toBe('false')
      expect(regionB1.scrollTop).toBe(scrollTopBeforeGrowth)
      expect(regionB1.scrollTop).toBeLessThan(3840 - 600.4 - 48)
      expect(getSessionScrollAnchor(sidUp)?.isAtBottom).toBe(false)
      expect(getSessionScrollAnchor(sidUp)?.topIndex).toBe(8)
      expect(getSessionScrollAnchor(sidUp)?.topSeq).toBe(9)

      // Unmount -> remount scrolled-up session
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedHostHarness sid={sidUp} entries={entriesUp} visible={false} />
          </TooltipProvider>,
        )
      })
      expect(getSessionScrollAnchor(sidUp)?.isAtBottom).toBe(false)
      expect(getSessionScrollAnchor(sidUp)?.topIndex).toBe(8)
      expect(getSessionScrollAnchor(sidUp)?.topSeq).toBe(9)

      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedHostHarness sid={sidUp} entries={entriesUp} visible={true} />
          </TooltipProvider>,
        )
      })
      await flushUi(sim)
      const regionB2 = elB.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      const scrollTopBeforeRemountGrowth = regionB2.scrollTop
      await act(async () => {
        sim.setOverrideScrollHeight(3960)
        sim.triggerResizeObservers()
      })
      await flushUi(sim)
      assertVirtuosoHealthy(elB, 'Case B scrolled-up remount + ResizeObserver')
      expect(regionB2.getAttribute('data-is-at-bottom')).toBe('false')
      expect(regionB2.scrollTop).toBe(scrollTopBeforeRemountGrowth)
      expect(regionB2.scrollTop).toBeLessThan(3960 - 600.4 - 48)
      expect(getSessionScrollAnchor(sidUp)?.isAtBottom).toBe(false)
      expect(getSessionScrollAnchor(sidUp)?.topIndex).toBe(8)
      expect(getSessionScrollAnchor(sidUp)?.topSeq).toBe(9)
    } finally {
      sim.restore()
    }
  })

  it('INV-V47-SEC3-03: 12-message short chat scrolled up to scrollTop=320 preserves upward scroll position across usage -> Cmd+1 unmount/remount without snapping to bottom', async () => {
    const sid = 'sess-sec3-03-short'
    const entries = makeLongTimelineEntries(sid, 12)

    await act(async () => {
      await i18n.changeLanguage('zh-CN')
      useAppStore.setState({
        activeView: 'chat',
        activeSessionId: sid,
        sessions: [makeSummary(sid, { title: 'Short Chat Sec3-03', last_seq: 12 })],
        snapshots: { [sid]: makeSnapshot(sid, entries, { title: 'Short Chat Sec3-03' }) },
        sessionErrors: {},
      })
    })

    const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
    await flushUi()

    const listEl1 = el.querySelector<HTMLElement>('[data-slot="chat-message-list"]')
    expect(listEl1?.getAttribute('data-virtualized')).toBe('false')
    const scroller1 = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
    Object.defineProperty(scroller1, 'scrollHeight', { configurable: true, get: () => 1800 })
    Object.defineProperty(scroller1, 'clientHeight', { configurable: true, get: () => 500 })

    // User scrolls up to scrollTop = 320
    await act(async () => {
      scroller1.scrollTop = 320
      scroller1.dispatchEvent(new Event('scroll', { bubbles: true }))
    })
    expect(getSessionScrollAnchor(sid)?.scrollTop).toBe(320)
    expect(getSessionScrollAnchor(sid)?.isAtBottom).toBe(false)

    // Simulate DOM clamping scroller1.scrollTop to 0 right before unmount (detached/clamped element)
    // Unmount cleanup MUST persist prevScrollTopRef.current (320), NEVER reading el.scrollTop (0).
    scroller1.scrollTop = 0

    await act(async () => {
      useAppStore.getState().setActiveView('usage')
    })
    await flushUi()
    expect(el.querySelector('[data-slot="chat-scroll-region"]')).toBeNull()
    expect(getSessionScrollAnchor(sid)?.scrollTop).toBe(320)
    expect(getSessionScrollAnchor(sid)?.isAtBottom).toBe(false)

    // Press Cmd+1 to remount ChatView
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: '1', metaKey: true, bubbles: true }))
    })
    await flushUi()

    const scroller2 = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
    expect(scroller2).not.toBeNull()
    expect(el.querySelector('[data-slot="chat-message-list"]')?.getAttribute('data-virtualized')).toBe('false')
    // Restored upward scrollTop = 320 (did NOT snap to bottom)
    expect(scroller2.scrollTop).toBe(320)
    expect(getSessionScrollAnchor(sid)?.scrollTop).toBe(320)
    expect(getSessionScrollAnchor(sid)?.isAtBottom).toBe(false)
  })

  it('INV-V47-SEC3-04: cycling all 5 unmounting main views + UnifiedThreadsView same-session re-select + sidecarOpen toggle keeps zero NaN and zero blank screen throughout', async () => {
    const sim = installRealBrowserLayoutSim(600)
    const sid = 'sess-sec3-04'
    const entries = makeLongTimelineEntries(sid, 30)

    try {
      const liveClient = makeMockClient({
        query: async (req) => {
          if (req.op === 'list_unified_threads') {
            return {
              op: 'unified_thread_list',
              rows: [
                {
                  session_id: sid,
                  title: 'Long Chat Sec3-04',
                  workspace_scope_id: null,
                  workspace_label: '',
                  worktree_branch: null,
                  backend_id: 'codex_cli',
                  status_facet: 'idle',
                  has_needs_you: false,
                  has_verify_alert: false,
                  active_epoch_no: 1,
                  updated_at_ms: 1_700_000_030_000,
                },
              ],
              next_cursor: null,
              has_more: false,
            }
          }
          if (req.op === 'load_session') {
            return {
              op: 'session_loaded',
              snapshot: makeSnapshot(sid, entries, { title: 'Long Chat Sec3-04' }),
            }
          }
          const demo = new DemoTransport({ streamDelayMs: 0 })
          return demo.query(req)
        },
      })

      await act(async () => {
        await i18n.changeLanguage('zh-CN')
        await useAppStore.getState().setClient(liveClient)
        useAppStore.setState({
          activeView: 'chat',
          sidecarOpen: false,
          activeSessionId: sid,
          sessions: [makeSummary(sid, { title: 'Long Chat Sec3-04', last_seq: 30 })],
          snapshots: { [sid]: makeSnapshot(sid, entries, { title: 'Long Chat Sec3-04' }) },
          sessionErrors: {},
        })
      })

      const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
      await flushUi(sim)
      assertVirtuosoHealthy(el, 'initial mount')

      // 1. Cycle all 5 unmounting main views -> Cmd+1 return to chat
      const unmountingViews = ['usage', 'needs-you', 'projects', 'bots', 'hiring'] as const
      for (const view of unmountingViews) {
        await act(async () => {
          useAppStore.getState().setActiveView(view)
        })
        await flushUi(sim)
        expect(el.querySelector('[data-slot="chat-message-list"]'), `${view} must unmount chat`).toBeNull()

        await act(async () => {
          window.dispatchEvent(new KeyboardEvent('keydown', { key: '1', metaKey: true, bubbles: true }))
        })
        await flushUi(sim)
        expect(useAppStore.getState().activeView).toBe('chat')
        assertVirtuosoHealthy(el, `after ${view} -> Cmd+1`)
      }

      // 2. Open UnifiedThreadsView and re-select the SAME sessionId
      await act(async () => {
        useAppStore.getState().setUnifiedThreadsOpen(true)
      })
      await flushUi(sim)
      const threadRow = document.querySelector<HTMLButtonElement>('[data-unified-thread-row]')
      expect(threadRow, 'UnifiedThreadsView must render same-session row').not.toBeNull()
      await act(async () => {
        threadRow!.click()
      })
      await flushUi(sim)
      expect(useAppStore.getState().unifiedThreadsOpen).toBe(false)
      expect(useAppStore.getState().activeSessionId).toBe(sid)
      assertVirtuosoHealthy(el, 'after UnifiedThreadsView re-select same sessionId')

      // 3. Toggle sidecarOpen (open -> collapse right panel)
      await act(async () => {
        useAppStore.setState({ sidecarOpen: true })
      })
      await flushUi(sim)
      assertVirtuosoHealthy(el, 'after sidecarOpen=true')

      await act(async () => {
        useAppStore.setState({ sidecarOpen: false })
      })
      await flushUi(sim)
      assertVirtuosoHealthy(el, 'after sidecarOpen=false')
    } finally {
      sim.restore()
    }
  })
})

describe('V471-PREAUDIT-UI §4 (INV-V47-SEC4-01..04): Virtualized L->S->L restore guard, rangeChanged driver & single-writer isolation', () => {
  function SharedSessionScrollPane({
    sid,
    entries,
    onAtBottomObserved,
  }: {
    sid: SessionId
    entries: TimelineEntry[]
    onAtBottomObserved?: (sid: SessionId, atBottom: boolean) => void
  }) {
    const { scrollRef, isAtBottom, hasNewContent, onScroll, onWheel, scrollToBottom } = useStickToBottom(
      [entries.length],
      48,
      sid,
    )
    onAtBottomObserved?.(sid, isAtBottom)
    return (
      <div
        ref={scrollRef}
        data-slot="chat-scroll-region"
        data-session-id={sid}
        data-is-at-bottom={String(isAtBottom)}
        data-has-new-content={String(hasNewContent)}
        onScroll={onScroll}
        onWheel={onWheel}
        style={{ height: '600px', overflowY: 'auto' }}
      >
        <button type="button" data-test-scroll-to-bottom onClick={scrollToBottom} />
        <ChatMessageList
          entries={entries}
          sessionId={sid}
          isGroupChat={true}
          bots={[]}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
          hostIsAtBottom={isAtBottom}
        />
      </div>
    )
  }

  it('INV-V47-SEC4-01: L(26, mid index=12) -> S(scrollTop=180) -> L with Commit 1 0px collapse scroll event + ResizeObserver expansion keeps isAtBottom=false throughout and settles at index=12', async () => {
    const sim = installRealBrowserLayoutSim(600)
    const sidL = 'sess-sec4-01-long'
    const sidS = 'sess-sec4-01-short'
    const entriesL = makeLongTimelineEntries(sidL, 26)
    const entriesS = makeLongTimelineEntries(sidS, 6)
    const observedAtBottomForLAfterReturn: boolean[] = []
    let trackingReturn = false

    try {
      sim.setOverrideScrollHeight(3120)
      recordSessionScrollAnchor(sidL, {
        scrollTop: 1440,
        isAtBottom: false,
        topIndex: 12,
        topSeq: 13,
      })

      const el = await mountNode(
        <SharedSessionScrollPane
          sid={sidL}
          entries={entriesL}
          onAtBottomObserved={(sid, atBottom) => {
            if (trackingReturn && sid === sidL) observedAtBottomForLAfterReturn.push(atBottom)
          }}
        />,
      )
      await flushUi(sim)
      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(region.scrollTop).toBe(1440)

      // Switch L -> S (short non-virtualized group scrolled to scrollTop = 180)
      sim.setOverrideScrollHeight(1000)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane
              sid={sidS}
              entries={entriesS}
              onAtBottomObserved={(sid, atBottom) => {
                if (trackingReturn && sid === sidL) observedAtBottomForLAfterReturn.push(atBottom)
              }}
            />
          </TooltipProvider>,
        )
      })
      await act(async () => {
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true }))
        region.scrollTop = 180
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      expect(region.scrollTop).toBe(180)
      expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(false)
      expect(getSessionScrollAnchor(sidL)?.topIndex).toBe(12)
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBe(13)

      // Switch S -> L with Commit 1 0px collapse & queued native scroll event clamping scrollTop 180 -> 0
      trackingReturn = true
      sim.setOverrideScrollHeight(0)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane
              sid={sidL}
              entries={entriesL}
              onAtBottomObserved={(sid, atBottom) => {
                if (trackingReturn && sid === sidL) observedAtBottomForLAfterReturn.push(atBottom)
              }}
            />
          </TooltipProvider>,
        )
      })
      // Simulate browser Commit 1 0px collapse clamping scrollTop -> 0 and firing scroll event
      await act(async () => {
        region.scrollTop = 0
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(false)

      // Virtuoso expands height from 0 -> 3120 and ResizeObserver fires repeatedly
      await act(async () => {
        sim.setOverrideScrollHeight(3120)
        sim.triggerResizeObservers()
      })
      await flushUi(sim)
      await act(async () => {
        sim.setOverrideScrollHeight(3480)
        sim.triggerResizeObservers()
      })
      await flushUi(sim)

      assertVirtuosoHealthy(el, 'INV-V47-SEC4-01 post S->L restore')
      expect(observedAtBottomForLAfterReturn.length).toBeGreaterThan(0)
      expect(observedAtBottomForLAfterReturn.every((v) => v === false)).toBe(true)
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      // Settled at index=12 (12 * 120 = 1440), zero pull to bottom (3480 - 600 = 2880)
      expect(region.scrollTop).toBe(1440)
      expect(region.scrollTop).toBeLessThan(3480 - 600 - 48)
      expect(el.querySelector('[data-index="12"]')).not.toBeNull()
      expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(false)
    } finally {
      sim.restore()
    }
  })

  it('INV-V47-SEC4-02: S(scrollTop=0) -> L with underestimated defaultItemHeight=120 + tall trailing bubbles (scrollToIndex(19) near underestimated bottom then expanding to 6200px) has zero false isAtBottom=true flip and zero pull to bottom', async () => {
    const sim = installRealBrowserLayoutSim(600)
    const sidL = 'sess-sec4-02-long'
    const sidS = 'sess-sec4-02-short'
    const entriesL = makeLongTimelineEntries(sidL, 26)
    const entriesS = makeLongTimelineEntries(sidS, 4)
    const observedAtBottomForL: boolean[] = []

    try {
      recordSessionScrollAnchor(sidL, {
        scrollTop: 2280,
        isAtBottom: false,
        topIndex: 19,
        topSeq: 20,
      })

      // Start on S at scrollTop = 0
      sim.setOverrideScrollHeight(500)
      const el = await mountNode(
        <SharedSessionScrollPane
          sid={sidS}
          entries={entriesS}
          onAtBottomObserved={(sid, atBottom) => {
            if (sid === sidL) observedAtBottomForL.push(atBottom)
          }}
        />,
      )
      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      expect(region.scrollTop).toBe(0)

      // Switch S(scrollTop=0) -> L where underestimated height (2900px) places scrollToIndex(19)
      // at scrollTop=2280 -> distance = 2900 - 2280 - 600 = 20px <= 48px (D1b bottom-contact trap!)
      sim.setOverrideScrollHeight(2900)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane
              sid={sidL}
              entries={entriesL}
              onAtBottomObserved={(sid, atBottom) => {
                if (sid === sidL) observedAtBottomForL.push(atBottom)
              }}
            />
          </TooltipProvider>,
        )
      })
      await flushUi(sim)
      // scrollToIndex(19) landed at 2280 (only 20px from underestimated 2900px bottom), yet
      // virtualizedRestoreActiveRef prevented onScroll from flipping isAtBottom to true.
      expect(region.scrollTop).toBe(2280)
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(false)

      // Tall trailing bubbles finish measuring and expand total scrollHeight to 6200px
      await act(async () => {
        sim.setOverrideScrollHeight(6200)
        sim.triggerResizeObservers()
      })
      await flushUi(sim)

      assertVirtuosoHealthy(el, 'INV-V47-SEC4-02 post 6200px expansion')
      expect(observedAtBottomForL.length).toBeGreaterThan(0)
      expect(observedAtBottomForL.every((v) => v === false)).toBe(true)
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(region.scrollTop).toBe(2280)
      expect(region.scrollTop).toBeLessThan(6200 - 600 - 48)
      expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(false)
    } finally {
      sim.restore()
    }
  })

  it('INV-V47-SEC4-03: Commit 1 scrollToIndex no-op (Xe drop before windowViewportRect) is recovered via rangeChanged(0) without topIndex:0 pollution, and user wheel immediately cancels guard', async () => {
    const sim = installRealBrowserLayoutSim(600)
    const sidL = 'sess-sec4-03-long'
    const sidS = 'sess-sec4-03-short'
    const entriesL = makeLongTimelineEntries(sidL, 26)
    const entriesS = makeLongTimelineEntries(sidS, 4)

    try {
      sim.setOverrideScrollHeight(3120)
      recordSessionScrollAnchor(sidL, {
        scrollTop: 1440,
        isAtBottom: false,
        topIndex: 12,
        topSeq: 13,
      })

      // Mount L without triggering ResizeObserver yet -> Commit 1 scrollToIndex is dropped by Xe
      // because windowViewportRect has not emitted yet.
      const el = await mountNode(<SharedSessionScrollPane sid={sidL} entries={entriesL} />)
      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      expect(region.scrollTop).toBe(0)
      expect(getSessionScrollAnchor(sidL)?.topIndex).toBe(12)
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBe(13)

      // Trigger ResizeObserver once -> windowViewportRect emits and Virtuoso fires rangeChanged(0)
      // synchronously BEFORE the scheduled rAF re-issues scrollToIndex(12).
      await act(async () => {
        sim.triggerResizeObservers()
        await Promise.resolve()
      })
      // Anchor MUST NOT be polluted with topIndex: 0
      expect(getSessionScrollAnchor(sidL)?.topIndex).toBe(12)
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBe(13)

      // Let rAF tick -> rangeChanged-driven scrollToIndex(12) recovers position to 1440
      await flushUi(sim)
      expect(region.scrollTop).toBe(1440)
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(getSessionScrollAnchor(sidL)?.topIndex).toBe(12)
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBe(13)

      // Part B: User wheel immediately cancels both ChatMessageList & useStickToBottom restore guards
      sim.setOverrideScrollHeight(500)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane sid={sidS} entries={entriesS} />
          </TooltipProvider>,
        )
      })
      sim.setOverrideScrollHeight(3120)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane sid={sidL} entries={entriesL} />
          </TooltipProvider>,
        )
      })
      // Fire ResizeObserver so rangeChanged(0) schedules restore rAF, then immediately send user wheel
      await act(async () => {
        sim.triggerResizeObservers()
        await Promise.resolve()
      })
      await act(async () => {
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: -60, bubbles: true }))
        region.scrollTop = 360
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushUi(sim)
      // Guard was cancelled immediately: restore rAF did NOT hijack scrollTop back to 1440,
      // and onScroll immediately recorded user's 360 scrollTop.
      expect(region.scrollTop).toBe(360)
      expect(getSessionScrollAnchor(sidL)?.scrollTop).toBe(360)
      expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(false)
    } finally {
      sim.restore()
    }
  })

  it('INV-V47-SEC4-04: multi-hop L(10)->S->L->scroll to 18->S->L never gets overwritten by stale prevTopSeqRef, scrollToBottom clears topIndex/topSeq, and cold eviction 0->26 restores with zero false hasNewContent', async () => {
    const sim = installRealBrowserLayoutSim(600)
    const sidL = 'sess-sec4-04-long'
    const sidS = 'sess-sec4-04-short'
    const entriesL = makeLongTimelineEntries(sidL, 30)
    const entriesS = makeLongTimelineEntries(sidS, 4)

    try {
      // Part A: Multi-hop L(10) -> S -> L -> scroll to 18 -> S -> L
      sim.setOverrideScrollHeight(3600)
      recordSessionScrollAnchor(sidL, {
        scrollTop: 1200,
        isAtBottom: false,
        topIndex: 10,
        topSeq: 11,
      })

      const el = await mountNode(<SharedSessionScrollPane sid={sidL} entries={entriesL} />)
      await flushUi(sim)
      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      expect(region.scrollTop).toBe(1200)

      // Hop 1: L -> S
      sim.setOverrideScrollHeight(500)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane sid={sidS} entries={entriesS} />
          </TooltipProvider>,
        )
      })
      expect(getSessionScrollAnchor(sidL)?.topIndex).toBe(10)
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBe(11)

      // Hop 2: S -> L (restores to 10)
      sim.setOverrideScrollHeight(3600)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane sid={sidL} entries={entriesL} />
          </TooltipProvider>,
        )
      })
      await flushUi(sim)
      expect(region.scrollTop).toBe(1200)

      // User scrolls L down so range.startIndex advances to 18 (scrollTop = 2480 -> visible top 2480-320=2160 = 18*120)
      await act(async () => {
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: 120, bubbles: true }))
        region.scrollTop = 2480
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushUi(sim)
      expect(getSessionScrollAnchor(sidL)?.topIndex).toBe(18)
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBe(19)
      expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(false)

      // Hop 3: L -> S (MUST NOT overwrite topSeq:19 with stale prevTopSeqRef=11!)
      sim.setOverrideScrollHeight(500)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane sid={sidS} entries={entriesS} />
          </TooltipProvider>,
        )
      })
      expect(getSessionScrollAnchor(sidL)?.topIndex).toBe(18)
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBe(19)
      expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(false)

      // Hop 4: S -> L (restores to index 18 -> 18 * 120 = 2160, NOT stale index 10 -> 1200)
      sim.setOverrideScrollHeight(3600)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane sid={sidL} entries={entriesL} />
          </TooltipProvider>,
        )
      })
      await flushUi(sim)
      expect(region.scrollTop).toBe(2160)
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBe(19)

      // Verify scrollToBottom explicitly clears topIndex & topSeq in saved anchor
      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-test-scroll-to-bottom]')?.click()
      })
      expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(true)
      expect(getSessionScrollAnchor(sidL)?.topIndex).toBeNull()
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBeNull()

      // Part B: Cold eviction 0 -> 26 restores correctly with zero false hasNewContent
      const sidCold = 'sess-sec4-04-cold'
      const entriesCold = makeLongTimelineEntries(sidCold, 26)
      recordSessionScrollAnchor(sidCold, {
        scrollTop: 1440,
        isAtBottom: false,
        topIndex: 12,
        topSeq: 13,
      })

      // Switch to cold-evicted session with entries = [] (0 rows initially)
      sim.setOverrideScrollHeight(0)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane sid={sidCold} entries={[]} />
          </TooltipProvider>,
        )
      })
      expect(el.querySelector('[data-slot="chat-message-list"]')?.getAttribute('data-virtualized')).toBe('false')
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(region.getAttribute('data-has-new-content')).toBe('false')

      // LoadSession resolves: entries transitions 0 -> 26 (virtualized becomes true)
      sim.setOverrideScrollHeight(3120)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <SharedSessionScrollPane sid={sidCold} entries={entriesCold} />
          </TooltipProvider>,
        )
      })
      // Simulate Commit 1 0px collapse scroll event during 0 -> 26 hydration
      await act(async () => {
        sim.setOverrideScrollHeight(0)
        region.scrollTop = 0
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
        sim.setOverrideScrollHeight(3120)
        sim.triggerResizeObservers()
      })
      await flushUi(sim)

      assertVirtuosoHealthy(el, 'INV-V47-SEC4-04 cold eviction 0->26')
      expect(region.getAttribute('data-has-new-content')).toBe('false')
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(region.scrollTop).toBe(1440)
      expect(getSessionScrollAnchor(sidCold)?.isAtBottom).toBe(false)
      expect(getSessionScrollAnchor(sidCold)?.topIndex).toBe(12)
      expect(getSessionScrollAnchor(sidCold)?.topSeq).toBe(13)
    } finally {
      sim.restore()
    }
  })
})
