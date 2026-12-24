// D80-UI-CURE Regression Suite (Demo v3.7.16 · INV-D80-01/04/07/08, 7-Locale Parity, CJK & D59 Guards).
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  FallbackChain,
  HiringCandidateProfile,
  NeedsYouEntry,
  QueryRequest,
  RecoveryQueueSnapshot,
  SessionSummary,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import { TooltipProvider } from '@/components/ui/tooltip'
import { OfferConfirmCard, type OfferConfirmPayload } from '@/components/hiring/OfferConfirmCard'
import { BotsGroupsView } from '@/components/views/BotsGroupsView'
import { GroupDetailPanel } from '@/components/bots/GroupDetailPanel'
import { ChatView } from '@/components/views/ChatView'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { formatProtocolErrorMessage, parseStructuredChatError } from '@/lib/formatProtocolError'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException } from '@/transport/client'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ACK_COMMITTED_KEY = 'hex.upgrade.ackCommitted'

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

function makeBackend(overrides: Partial<AgentBackendStatus> = {}): AgentBackendStatus {
  return {
    backend_id: 'codex-cli',
    host_id: { kind: 'local_host' },
    display_name: 'Codex',
    kind: 'cli',
    capabilities: {
      streaming: true,
      native_tools: true,
      mcp_injection: true,
      session_resume: true,
      multimodal_vision: true,
      exact_usage_tokens: true,
      quota_probe: true,
      cua_compatible: false,
      cancel_inflight: true,
    },
    orthogonal: {
      installation: { kind: 'available', resolved_path: '/usr/local/bin/codex', version: '1.0.0' },
      auth: 'authenticated',
      protocol: { kind: 'cli' },
      driver_version: '1.0.0',
      privilege_boundary: 'local_user_privilege',
      inspected_at_ms: 1765700000000,
    },
    ui_status: {
      primary: 'ready',
      sub_badges: [],
    },
    available_models: ['gpt-6.3-astra', 'gpt-6.1-mini'],
    dispatch_readiness: 'ready_direct',
    ...overrides,
  }
}

function makeCandidate(overrides: Partial<HiringCandidateProfile> = {}): HiringCandidateProfile {
  return {
    candidate_id: 'cand-d80-1',
    ordinal: 1,
    display_name: 'QA Lead',
    color_token: 'blue',
    work_soul_summary: 'Strict release gatekeeper',
    work_soul_markdown: '# QA Lead\nVerify release quality thoroughly.',
    persona: null,
    recommended_backend_id: 'codex-cli',
    recommended_model_id: 'gpt-6.3-astra',
    recommended_skills: [],
    recommended_mcp_servers: [],
    ...overrides,
  }
}

function makeRecoveryQueue(sessionId: string, unresolved: boolean): RecoveryQueueSnapshot {
  return {
    auto_resume_safe_count: 0,
    human_review_required_count: unresolved ? 1 : 0,
    halted_count: 0,
    entries: unresolved
      ? [
          {
            command_id: 'cmd-d80-rec-1',
            action_id: 'act-d80-rec-1',
            session_id: sessionId,
            turn_id: 'turn-d80-rec-1',
            attempt_count: 1,
            max_recovery_attempts: 3,
            status: 'review',
            disposition: {
              kind: 'outcome_unknown_review',
              reasons: ['unknown_external_write'],
            },
            has_unknown_external_write: true,
            has_pending_human_approval: false,
            idempotent_safe: false,
            summary: 'External write requires reconciliation',
          },
        ]
      : [],
  }
}

beforeEach(async () => {
  localStorage.removeItem(ACK_COMMITTED_KEY)
  await i18n.changeLanguage('zh-CN')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
})

afterEach(async () => {
  localStorage.removeItem(ACK_COMMITTED_KEY)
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
  vi.restoreAllMocks()
})

describe('D80-UI-CURE: Zero-Brick & Keychain Closure', () => {
  // ---------------------------------------------------------------------------
  // Scenario 1: bootstrap() survives query_memories SecretRedactionBlocked
  // ---------------------------------------------------------------------------
  it('Scenario 1: bootstrap() still hydrates connected/sessions/projects/bots/groups/backends when query_memories throws SecretRedactionBlocked', async () => {
    const freshDemo = new DemoTransport()
    const origQuery = freshDemo.query.bind(freshDemo)
    vi.spyOn(freshDemo, 'query').mockImplementation(async (req: QueryRequest) => {
      if (req.op === 'query_memories') {
        throw new ProtocolErrorException({
          code: 'secret_redaction_blocked',
          message: 'SecretRedactionBlocked: poisoned memory entry',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origQuery(req)
    })

    await act(async () => {
      await useAppStore.getState().setClient(freshDemo)
      await useAppStore.getState().bootstrap()
      await useAppStore.getState().refreshProjects()
    })

    const state = useAppStore.getState()
    expect(state.connected).toBe(true)
    expect(state.bootstrapping).toBe(false)
    expect(state.memories).toEqual([])
    expect(state.sessions.length).toBeGreaterThan(0)
    expect(state.bots.length).toBeGreaterThan(0)
    expect(state.groups.length).toBeGreaterThan(0)
    expect(state.backends.length).toBeGreaterThan(0)
    expect(Array.isArray(state.projects)).toBe(true)
  })

  // ---------------------------------------------------------------------------
  // Scenario 2: OfferConfirmCard defaults to DEFAULT_CHAIN (null), never Offline demo
  // ---------------------------------------------------------------------------
  it('Scenario 2: OfferConfirmCard defaults to DEFAULT_CHAIN, shows real ready non-demo route, and submits fallbackChainId: null even when fallbackChains[0] is Offline demo', async () => {
    const demoBackend = makeBackend({
      backend_id: 'offline-demo',
      display_name: 'Offline demo',
      available_models: ['demo-v1'],
      dispatch_readiness: 'ready_demo',
    })
    const codexBackend = makeBackend({
      backend_id: 'codex-cli',
      display_name: 'Codex',
      available_models: ['default', 'gpt-6.3-astra'],
      dispatch_readiness: 'ready_direct',
    })
    const offlineChain: FallbackChain = {
      chain_id: 'chain-offline-demo',
      name: 'Offline demo',
      shared: false,
      updated_at_ms: 1765700000000,
      slots: [
        {
          backend_id: 'offline-demo',
          model_id: 'demo-v1',
          health: { kind: 'ready' },
        },
      ],
    }

    await act(async () => {
      useAppStore.setState({ backends: [demoBackend, codexBackend] })
    })

    const onConfirm = vi.fn<(payload: OfferConfirmPayload) => void>()
    const candidate = makeCandidate({
      recommended_backend_id: 'codex-cli',
      recommended_model_id: 'default',
    })

    await mountNode(
      <OfferConfirmCard
        open
        candidate={candidate}
        groups={[]}
        fallbackChains={[offlineChain]}
        defaultGroupId={null}
        submitting={false}
        onOpenChange={() => {}}
        onConfirm={onConfirm}
      />,
    )

    const selectEl = document.querySelector<HTMLButtonElement & { value?: string }>('[data-offer-chain-select]')
    expect(selectEl).not.toBeNull()
    expect(selectEl!.value).toBe('__default_chain__')
    const defaultOptText = selectEl!.textContent ?? ''
    expect(defaultOptText).toContain('Codex')
    expect(defaultOptText).toContain('gpt-6.3-astra')
    expect(defaultOptText).not.toContain('Offline demo')

    const confirmBtn = document.querySelector<HTMLButtonElement>('[data-offer-confirm-btn]')!
    await act(async () => {
      confirmBtn.click()
    })
    expect(onConfirm).toHaveBeenCalledTimes(1)
    expect(onConfirm.mock.calls[0]?.[0].fallbackChainId).toBeNull()

    // Fallback when no ready non-demo backend exists: still defaults to __default_chain__ with clean defaultChainOption
    await act(async () => {
      useAppStore.setState({ backends: [demoBackend] })
    })
    const fallbackSelect = document.querySelector<HTMLButtonElement & { value?: string }>('[data-offer-chain-select]')!
    expect(fallbackSelect.value).toBe('__default_chain__')
    expect(fallbackSelect.textContent).toContain(i18n.t('hiring.defaultChainOption'))
  })

  // ---------------------------------------------------------------------------
  // Scenario 3: BotsGroupsView / GroupDetailPanel zero cross-session workspace leak + ChatView snapshot fallback
  // ---------------------------------------------------------------------------
  it('Scenario 3: BotsGroupsView/GroupDetailPanel passes unbound when active session is unbound and ChatView uses activeSessionSummary without snapshot', async () => {
    const group = useAppStore.getState().groups[0]!
    const bots = useAppStore.getState().bots
    const staleProjectWs = {
      kind: 'directory' as const,
      scope_id: 'ws-stale-pelican',
      dir_hash: 'a'.repeat(64),
      display_name: '/Users/qa/hex-v375-pelican-project',
    }
    const unboundSession: SessionSummary = {
      session_id: 'sess-active-unbound',
      host_id: { kind: 'local_host' },
      title: 'Fresh chat',
      target: { kind: 'direct_bot', bot_id: bots[0]!.bot_id },
      workspace: { kind: 'unbound' },
      last_seq: 0,
      is_running: false,
      pinned: false,
      archived: false,
      created_at_ms: 1765700001000,
      updated_at_ms: 1765700002000,
    }
    const staleBoundSession: SessionSummary = {
      session_id: 'sess-old-pelican',
      host_id: { kind: 'local_host' },
      title: 'Old Pelican',
      target: { kind: 'direct_bot', bot_id: bots[0]!.bot_id },
      workspace: staleProjectWs,
      last_seq: 3,
      is_running: false,
      pinned: false,
      archived: false,
      created_at_ms: 1765700000000,
      updated_at_ms: 1765700000500,
    }

    const createSpy = vi.spyOn(useAppStore.getState(), 'createNewSession').mockResolvedValue(null)
    await act(async () => {
      useAppStore.setState({
        activeSessionId: unboundSession.session_id,
        sessions: [staleBoundSession, unboundSession],
        snapshots: {},
        selectedBotId: null,
        selectedGroupId: group.group_id,
      })
    })

    const viewEl = await mountNode(<BotsGroupsView />)
    const startChatBtn = viewEl.querySelector<HTMLButtonElement>('[data-group-start-chat-btn]')!
    expect(startChatBtn).not.toBeNull()
    await act(async () => {
      startChatBtn.click()
    })

    expect(createSpy).toHaveBeenCalledWith(
      { kind: 'group_chat', group_id: group.group_id },
      { kind: 'unbound' },
      group.display_name,
    )

    // Standalone GroupDetailPanel with unbound scope also strictly passes { kind: 'unbound' }
    createSpy.mockClear()
    const detailEl = await mountNode(
      <GroupDetailPanel
        group={group}
        bots={bots}
        activeWorkspaceScope={{ kind: 'unbound' }}
        onEditAvatar={() => {}}
      />,
    )
    await act(async () => {
      detailEl.querySelector<HTMLButtonElement>('[data-group-start-chat-btn]')!.click()
    })
    expect(createSpy).toHaveBeenCalledWith(
      { kind: 'group_chat', group_id: group.group_id },
      { kind: 'unbound' },
      group.display_name,
    )

    // ChatView without snapshot derives group title, target, and workspace from activeSessionSummary (never Offline demo)
    const activeGroupSession: SessionSummary = {
      session_id: 'sess-group-no-snap',
      host_id: { kind: 'local_host' },
      title: 'Release Squad Room',
      target: { kind: 'group_chat', group_id: group.group_id },
      workspace: {
        kind: 'directory',
        scope_id: 'ws-release-room',
        dir_hash: 'c'.repeat(64),
        display_name: '/Users/qa/release-squad',
      },
      last_seq: 1,
      is_running: false,
      pinned: false,
      archived: false,
      created_at_ms: 1765700003000,
      updated_at_ms: 1765700004000,
    }
    const offlineDemoBot = {
      ...bots[0]!,
      bot_id: 'bot-offline-first',
      display_name: 'Offline demo',
      fallback_chain_id: 'chain-offline-demo',
    }
    await act(async () => {
      useAppStore.setState({
        activeSessionId: activeGroupSession.session_id,
        sessions: [activeGroupSession],
        snapshots: {},
        bots: [offlineDemoBot, ...bots],
      })
    })

    const chatEl = await mountNode(<ChatView macOverride={false} />)
    const header = chatEl.querySelector('header') ?? chatEl
    expect(header.textContent).toContain('Release Squad Room')
    expect(header.textContent).toContain('release-squad')
    expect(header.textContent).not.toContain('Offline demo')
  })

  // ---------------------------------------------------------------------------
  // Scenario 4: hydratePostRestartResume deduplicates committed upgrade banner by watermark
  // ---------------------------------------------------------------------------
  it('Scenario 4: hydratePostRestartResume shows banner on first committed watermark, suppresses same-version restart, and shows on new committed_at_ms', async () => {
    const client = useAppStore.getState().client
    const origQuery = client.query.bind(client)
    let committedAtMs = 1765700001000
    let activeVersion = '3.7.16'

    vi.spyOn(client, 'query').mockImplementation(async (req: QueryRequest) => {
      if (req.op === 'get_upgrade_status') {
        return {
          op: 'upgrade_status',
          status: {
            current_version: activeVersion,
            phase: {
              kind: 'committed',
              active_version: activeVersion,
              committed_at_ms: committedAtMs,
            },
            trial_timeout_ms: 30_000,
            updated_at_ms: committedAtMs,
            snapshot_precheck: null,
          },
        }
      }
      if (req.op === 'list_recovery_checkpoints') {
        return { op: 'recovery_checkpoint_list', queue: makeRecoveryQueue('sess-x', false) }
      }
      if (req.op === 'get_ui_resume_state') {
        return {
          op: 'ui_resume_state',
          state: { active_session_id: null, open_session_ids: [], split_session_id: null, updated_at_ms: 0 },
        }
      }
      return origQuery(req)
    })

    // 1. First observation of real upgrade -> shows banner and writes watermark
    await act(async () => {
      useAppStore.setState({ resumeBanner: null })
      await useAppStore.getState().hydratePostRestartResume()
    })
    expect(useAppStore.getState().resumeBanner?.version).toBe('3.7.16')
    expect(localStorage.getItem(ACK_COMMITTED_KEY)).toBe('3.7.16:1765700001000')

    // 2. Plain restart on same version & committed_at_ms -> suppresses banner
    await act(async () => {
      await useAppStore.getState().hydratePostRestartResume()
    })
    expect(useAppStore.getState().resumeBanner).toBeNull()

    // 3. New committed_at_ms -> shows banner again and updates watermark
    committedAtMs = 1765700099000
    await act(async () => {
      await useAppStore.getState().hydratePostRestartResume()
    })
    expect(useAppStore.getState().resumeBanner?.version).toBe('3.7.16')
    expect(localStorage.getItem(ACK_COMMITTED_KEY)).toBe('3.7.16:1765700099000')

    // 4. Explicit restoredVersion with new committed_at_ms persists watermark so subsequent plain restart stays null
    committedAtMs = 1765700150000
    activeVersion = '3.7.17'
    await act(async () => {
      await useAppStore.getState().hydratePostRestartResume({ restoredVersion: '3.7.17' })
    })
    expect(useAppStore.getState().resumeBanner?.version).toBe('3.7.17')
    expect(localStorage.getItem(ACK_COMMITTED_KEY)).toBe('3.7.17:1765700150000')

    await act(async () => {
      await useAppStore.getState().hydratePostRestartResume()
    })
    expect(useAppStore.getState().resumeBanner).toBeNull()
  })

  // ---------------------------------------------------------------------------
  // Scenario 5: resolveNeedsYou + historical turn_failed replay -> zero second red card, resolved gray card
  // ---------------------------------------------------------------------------
  it('Scenario 5: resolving recovery_checkpoint clears sessionErrors, ignores historical unknown_side_effect_in_flight replay, hides ChatView second red card, and converges ChatMessageItem to resolved=true with 0 blue buttons', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const client = useAppStore.getState().client
    const origQuery = client.query.bind(client)
    const origCommand = client.command.bind(client)
    let resolved = false

    const querySpy = vi.spyOn(client, 'query').mockImplementation(async (req: QueryRequest) => {
      if (req.op === 'list_recovery_checkpoints') {
        return { op: 'recovery_checkpoint_list', queue: makeRecoveryQueue(sid, !resolved) }
      }
      return origQuery(req)
    })
    vi.spyOn(client, 'command').mockImplementation(async (req) => {
      if (req.op === 'resolve_needs_you') {
        resolved = true
        return {
          op: 'needs_you_resolved',
          receipt: {
            item_id: req.item_id,
            host_approval_receipt_id: null,
            resolved_at_ms: 1765700010000,
          },
        }
      }
      return origCommand(req)
    })

    const recoveryEntry: NeedsYouEntry = {
      item_id: 'ny-d80-rec-1',
      rev: 1,
      severity: 'high',
      title: 'Recovery review',
      summary: 'External write requires reconciliation',
      workspace_scope_id: null,
      bot_id: null,
      requires_host_approval_receipt: false,
      created_at_ms: 1765700005000,
      detail: {
        kind: 'recovery_checkpoint',
        entry: makeRecoveryQueue(sid, true).entries[0]!,
      },
    }

    const baseSnap = useAppStore.getState().snapshots[sid]!
    const noticeEntry: TimelineEntry = {
      seq: 42,
      session_id: sid,
      timestamp_ms: 1765700006000,
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'unknown_side_effect_in_flight',
        message: 'Previous write outcome unknown.',
      },
    }

    await act(async () => {
      useAppStore.setState({
        needsYouEntries: [recoveryEntry],
        recoveryQueue: makeRecoveryQueue(sid, true),
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: { ...baseSnap, entries: [...baseSnap.entries, noticeEntry] },
        },
        sessionErrors: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-d80-rec-1',
            error: {
              code: 'unknown_side_effect_in_flight',
              message: 'Previous write outcome unknown.',
              retryable: false,
              recovery_action: { kind: 'inspect_unknown_side_effect', session_id: sid, turn_id: 'turn-d80-rec-1' },
            },
          },
        },
      })
    })

    // 1. Resolve via NeedsYou -> clears sessionErrors[sid], refreshes recoveryQueue & cached snapshot
    await act(async () => {
      const outcome = await useAppStore
        .getState()
        .resolveNeedsYou(recoveryEntry, {
          kind: 'confirm_recovery',
          decision: 'confirm_resume',
          new_command_id: null,
        })
      expect(outcome).toBe('resolved')
    })

    expect(useAppStore.getState().sessionErrors[sid]).toBeUndefined()
    expect(useAppStore.getState().recoveryQueue?.entries).toEqual([])
    expect(querySpy).toHaveBeenCalledWith(expect.objectContaining({ op: 'list_recovery_checkpoints', include_terminal: false }))
    expect(querySpy).toHaveBeenCalledWith(expect.objectContaining({ op: 'load_session', session_id: sid }))

    // 2. Replay historical turn_failed(unknown_side_effect_in_flight) with no live matching turn -> suppressed!
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed',
        session_id: sid,
        turn_id: 'turn-d80-rec-1',
        bot_id: useAppStore.getState().bots[0]!.bot_id,
        attempt_epoch: 1,
        seq: 43,
        failure: 'unknown_side_effect_in_flight',
        error: {
          code: 'unknown_side_effect_in_flight',
          message: 'Historical replay',
          retryable: false,
          recovery_action: { kind: 'inspect_unknown_side_effect', session_id: sid, turn_id: 'turn-d80-rec-1' },
        },
        per_slot_reasons: [],
      })
    })
    expect(useAppStore.getState().sessionErrors[sid]).toBeUndefined()

    // 3. Even if a stale sessionError were still present while recoveryQueue is empty, ChatView hides the second red card
    await act(async () => {
      useAppStore.setState({
        sessionErrors: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-d80-rec-1',
            error: {
              code: 'unknown_side_effect_in_flight',
              message: 'Stale historical error',
              retryable: false,
              recovery_action: { kind: 'inspect_unknown_side_effect', session_id: sid, turn_id: 'turn-d80-rec-1' },
            },
          },
        },
      })
    })
    const chatEl = await mountNode(<ChatView macOverride={false} />)
    expect(chatEl.querySelector('[data-slot="session-inline-error"]')).toBeNull()

    // 4. ChatMessageItem converges to neutral resolved=true card with 0 blue inspect buttons
    const itemEl = await mountNode(
      <ChatMessageItem
        entry={noticeEntry}
        sessionId={sid}
        isGroupChat={false}
        isGroupedContinuation={false}
        spacingClass=""
        spacingKind="first"
        retryPrompt={null}
        liveTurnActive={false}
        switched={false}
        bots={useAppStore.getState().bots}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
        onReply={vi.fn()}
      />,
    )
    const resolvedCard = itemEl.querySelector('[data-structured-error-card="true"]')!
    expect(resolvedCard).not.toBeNull()
    expect(resolvedCard.getAttribute('data-error-resolved')).toBe('true')
    expect(itemEl.querySelector('[data-inspect-unknown-btn]')).toBeNull()

    // 5. Safety guard: genuine live-turn failure IS preserved even when recoveryQueue is empty
    await act(async () => {
      useAppStore.setState({
        sessionErrors: {},
        liveTurns: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-live-99',
            bot_id: useAppStore.getState().bots[0]!.bot_id,
            attempt_epoch: 1,
            last_seq: 44,
            backend_id: 'codex-cli',
            model_id: 'gpt-6.3-astra',
            text: '',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            status: 'streaming',
            error: null,
          },
        },
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed',
        session_id: sid,
        turn_id: 'turn-live-99',
        bot_id: useAppStore.getState().bots[0]!.bot_id,
        attempt_epoch: 1,
        seq: 45,
        failure: 'unknown_side_effect_in_flight',
        error: {
          code: 'unknown_side_effect_in_flight',
          message: 'Live write side effect unknown',
          retryable: false,
          recovery_action: { kind: 'inspect_unknown_side_effect', session_id: sid, turn_id: 'turn-live-99' },
        },
        per_slot_reasons: [],
      })
    })
    expect(useAppStore.getState().sessionErrors[sid]?.turn_id).toBe('turn-live-99')
  })

  // ---------------------------------------------------------------------------
  // Scenario 6: Keychain storage unavailable & focus-lost user_cancelled formatting
  // ---------------------------------------------------------------------------
  it('Scenario 6: maps Keychain storage unavailable to localized errors.keychainUnavailable and preserves localized focus-lost user_cancelled copy', async () => {
    await i18n.changeLanguage('zh-CN')
    const kcZh = formatProtocolErrorMessage({
      code: 'backend_unavailable',
      message: 'Keychain storage unavailable',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(kcZh).toBe(zhCnLocale.errors.keychainUnavailable)

    const kcCard = parseStructuredChatError({
      code: 'backend_unavailable',
      message: 'Keychain storage unavailable',
      recovery_action: { kind: 'none' },
    })
    expect(kcCard.title).toBe(zhCnLocale.errors.keychainUnavailable)

    const focusLostZh = '窗口失去焦点，本次确认已取消。请保持 Hexagon 在前台后重试。'
    expect(
      formatProtocolErrorMessage({
        code: 'user_cancelled',
        message: focusLostZh,
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    ).toBe(focusLostZh)

    await i18n.changeLanguage('en')
    expect(
      formatProtocolErrorMessage({
        code: 'backend_unavailable',
        message: 'Keychain storage unavailable',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    ).toBe(enLocale.errors.keychainUnavailable)

    const focusLostEn = 'Confirmation cancelled because Hexagon lost focus. Keep Hexagon active and retry.'
    expect(
      formatProtocolErrorMessage({
        code: 'user_cancelled',
        message: focusLostEn,
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    ).toBe(focusLostEn)

    // Blank or bare enum tokens still fall back to errors.userCancelled
    for (const bare of ['', '   ', 'UserCancelled', 'user_cancelled']) {
      expect(
        formatProtocolErrorMessage({
          code: 'user_cancelled',
          message: bare,
          retryable: false,
          recovery_action: { kind: 'none' },
        }),
      ).toBe(enLocale.errors.userCancelled)
    }
  })

  // ---------------------------------------------------------------------------
  // Scenario 7: 7-locale parity, 0 CJK leaks in non-CJK locales, 0 D59 forbidden words
  // ---------------------------------------------------------------------------
  it('Scenario 7: all 7 locales have parity for new D80 keys with zero CJK leaks and zero D59 forbidden words', () => {
    const locales = {
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
      en: enLocale,
      ja: jaLocale,
      es: esLocale,
      fr: frLocale,
      pt: ptLocale,
    } as const

    const nonCjkLocales = new Set(['en', 'es', 'fr', 'pt'])
    const cjkRe = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
    const d59ForbiddenRe = /relay|中继|中转|中轉|リレー|relais|retransm|proxy|代理/i

    for (const [code, loc] of Object.entries(locales)) {
      const kc = loc.errors.keychainUnavailable
      const route = loc.hiring.defaultChainWithRoute

      expect(typeof kc).toBe('string')
      expect(kc.trim().length).toBeGreaterThan(0)
      expect(typeof route).toBe('string')
      expect(route).toContain('{{engine}}')
      expect(route).toContain('{{model}}')

      expect(d59ForbiddenRe.test(kc)).toBe(false)
      expect(d59ForbiddenRe.test(route)).toBe(false)

      if (nonCjkLocales.has(code)) {
        expect(cjkRe.test(kc)).toBe(false)
        expect(cjkRe.test(route)).toBe(false)
      }
    }
  })
})
