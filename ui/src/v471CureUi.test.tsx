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
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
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
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
    useAppStore.setState({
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

    // 1. Prefixed native_permission_denied + PolicyDenied -> PolicyDenied wins & surfaces real detail
    const prefixed = matchSystemRejectionMessage(
      'native_permission_denied: PolicyDenied: Workspace permission boundary',
    )
    expect(prefixed).not.toBeNull()
    expect(prefixed!.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(prefixed!.reason).toBe('Workspace permission boundary')
    expect(prefixed!.rawCode).toBe('policy_hard_refusal')

    // 2. Lowercase snake_case prefixed policy_denied also surfaces detail
    const snakePrefixed = matchSystemRejectionMessage(
      'native_permission_denied: policy_denied: read-only linked repo',
    )
    expect(snakePrefixed).not.toBeNull()
    expect(snakePrefixed!.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(snakePrefixed!.reason).toBe('read-only linked repo')

    // 3. Unprefixed PolicyDenied & Blocked by workspace policy
    const unprefixed = matchSystemRejectionMessage('PolicyDenied: Linked repo is read-only')
    expect(unprefixed).not.toBeNull()
    expect(unprefixed!.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(unprefixed!.reason).toBe('Linked repo is read-only')

    const blockedByPolicy = matchSystemRejectionMessage(
      'native_permission_denied: Blocked by workspace policy: outside workspace root',
    )
    expect(blockedByPolicy).not.toBeNull()
    expect(blockedByPolicy!.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(blockedByPolicy!.reason).toBe('outside workspace root')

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
    expect(rpcPrefixed!.reason).toBe('Workspace permission boundary')
    expect(rpcPrefixed!.reason).not.toContain('-32003')

    const rpcInner = localizeToolReceiptSummary(
      'native_permission_denied: PolicyDenied: RPC error (-32603): Workspace permission boundary',
      { toolName: 'native_permission_denied', failed: true },
    )
    expect(rpcInner).toContain(zhCnLocale.errors.policyDeniedTitle)
    expect(rpcInner).toContain('Workspace permission boundary')
    expect(rpcInner).not.toContain('-32603')

    // 7. parseStructuredChatError with identical message & details does not duplicate PolicyDenied detail
    const parsed = parseStructuredChatError({
      code: 'policy_hard_refusal',
      message: 'native_permission_denied: PolicyDenied: Workspace permission boundary',
      details: 'native_permission_denied: PolicyDenied: Workspace permission boundary',
    })
    expect(parsed.title).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(parsed.reason).toBe('Workspace permission boundary')

    // 8. RichToolReceiptCard surfaces PolicyDenied title & detail instead of generic nativePermissionDeniedTitle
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
    expect(cardEl.textContent).toContain('Workspace permission boundary')
    expect(cardEl.textContent).not.toContain(zhCnLocale.errors.nativePermissionDeniedTitle)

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
