// V415 UI Cure Part 2 Regression Suite:
// - Group 4 (V414 §5, INV-V414-SEC5-08 UI): Git stash conflict refresh, DemoTransport untracked cleanup, zh-CN/zh-TW 储藏/儲藏.
// - Group 5 (V414 §6, INV-V414-SEC6 UI): timelineEntryFlags, snapshot refresh on steer/cancel, root user anchoring,
//   retry bar coexistence beneath interrupted partial content, Steered & Stopped badges.
// - Group 6 (V414 §7, INV-V414-SEC7-01..10): Sidebar hover overlay, narrow header/composer responsive classes,
//   1-click Live Steer / Interrupt+Requeue / Queue & RouteTargetCascader quick-switch bar.
// - Group 7 (4.15.0 Governance): 4.15.0 version parity, 7-locale 3,224-key symmetry, 0 FORBIDDEN_RE, 0 CJK leaks, store.ts <= 4276L.
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AgentBackendStatus, CommandResponse, SessionSummary, TimelineEntry } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import uiPackageJson from '../package.json'
import { APP_VERSION, DEFAULT_APP_VERSION } from '@/lib/appVersion'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException } from '@/transport'
import { getSteeredTurnId, isInterruptedAssistant } from '@/lib/timelineEntryFlags'
import { findLastUserIndexInActiveEpoch } from '@/stores/sessionEpochSlice'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { ChatView } from '@/components/views/ChatView'
import { ChatComposer } from '@/components/chat/ChatComposer'
import { ComposerQueueBar } from '@/components/chat/ComposerQueueBar'
import { ShadowPrecompactBadge } from '@/components/chat/ShadowPrecompactBadge'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'
import { SidebarProjectRow } from '@/components/shell/SidebarProjectRow'
import { SidebarSessionsList } from '@/components/shell/SidebarSessionsList'
import { TooltipProvider } from '@/components/ui/tooltip'
import type { ReactNode } from 'react'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ALL_LOCALES = {
  en: enLocale,
  es: esLocale,
  fr: frLocale,
  ja: jaLocale,
  pt: ptLocale,
  'zh-CN': zhCnLocale,
  'zh-TW': zhTwLocale,
} as const
const LATIN_LOCALES = ['en', 'es', 'fr', 'pt'] as const
const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized|SharedCheckout|QuotaReserveGate)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

function flattenKeys(obj: unknown, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  if (!obj || typeof obj !== 'object') return out
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    const next = prefix ? `${prefix}.${k}` : k
    if (typeof v === 'string') out[next] = v
    else if (v && typeof v === 'object') Object.assign(out, flattenKeys(v, next))
  }
  return out
}

function extractPlaceholders(str: string): string[] {
  return [...str.matchAll(/\{\{\s*([\w.-]+)\s*\}\}/g)].map((m) => m[1]!).sort()
}

async function readSrcRelative(relPath: string): Promise<string> {
  const fsSpecifier = 'node:fs'
  const fsMod = (await import(/* @vite-ignore */ fsSpecifier)) as {
    readFileSync: (p: URL, enc: string) => string
  }
  return fsMod.readFileSync(new URL(relPath, import.meta.url), 'utf8')
}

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
    await new Promise((r) => setTimeout(r, 0))
  })
  return container
}

beforeEach(async () => {
  vi.restoreAllMocks()
  window.localStorage.clear()
  await i18n.changeLanguage('en')
  demo = new DemoTransport()
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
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
  window.localStorage.clear()
  vi.restoreAllMocks()
})

// =============================================================================
// Group 4 — V414 §5 (INV-V414-SEC5-08 UI)
// =============================================================================
describe('V415 Group 4 (V414 §5): Git Stash Conflict Refresh, Demo Untracked Cleanup & Chinese 储藏/儲藏', () => {
  it('INV-V414-SEC5-08: runGitStashOp refreshes working status + stash list on Conflict with stash_ref and Demo removes untracked files', async () => {
    const scopeId = useAppStore.getState().boundWorkspaces[0]?.scope_id ?? 'ws-demo-repo'
    const refreshStatusSpy = vi.spyOn(useAppStore.getState(), 'refreshGitWorkingStatus').mockResolvedValue(null)
    const listStashesSpy = vi.spyOn(useAppStore.getState(), 'listGitStashes').mockResolvedValue([])
    const pushToastSpy = vi.spyOn(useAppStore.getState(), 'pushToast')

    vi.spyOn(demo, 'command').mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'conflict',
        message: 'Partial untracked cleanup failure',
        details: 'stash_ref=stash@{0};untracked_remaining=2',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )

    const ok = await useAppStore.getState().runGitStashOp(scopeId, {
      kind: 'push',
      message: 'save wip',
      include_untracked: true,
    })
    expect(ok).toBe(false)
    expect(refreshStatusSpy).toHaveBeenCalledWith(scopeId)
    expect(listStashesSpy).toHaveBeenCalledWith(scopeId)
    expect(pushToastSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        tone: 'info',
        text: expect.stringContaining('stash@{0}'),
      }),
    )

    // DemoTransport removes stashed untracked file when include_untracked: true
    vi.restoreAllMocks()
    const freshDemo = new DemoTransport()
    freshDemo.upsertDemoWorkspaceFileForTest('untracked-snow.txt', 'snow drift')
    const beforeFiles = await freshDemo.query({
      op: 'get_git_working_status',
      workspace_scope_id: scopeId,
    })
    expect(
      beforeFiles.op === 'git_working_status' &&
        (beforeFiles.status.entries ?? []).some((e) => e.rel_path === 'untracked-snow.txt'),
    ).toBe(true)

    await freshDemo.command({
      op: 'run_git_stash_op',
      workspace_scope_id: scopeId,
      stash_op: { kind: 'push', message: 'stash untracked', include_untracked: true },
    })
    const afterFiles = await freshDemo.query({
      op: 'get_git_working_status',
      workspace_scope_id: scopeId,
    })
    expect(
      afterFiles.op === 'git_working_status' &&
        (afterFiles.status.entries ?? []).some((e) => e.rel_path === 'untracked-snow.txt'),
    ).toBe(false)

    // Chinese Stash copy cleanly distinct from Stage
    expect(zhCnLocale.git.scStashPush).toBe('储藏')
    expect(zhCnLocale.git.scStashes).toBe('储藏列表')
    expect(zhCnLocale.git.scStageFile).toContain('暂存')
    expect(zhTwLocale.git.scStashPush).toBe('儲藏')
    expect(zhTwLocale.git.scStashes).toBe('儲藏清單')
    expect(zhTwLocale.git.scStageFile).toContain('暫存')
  })
})

// =============================================================================
// Group 5 — V414 §6 (INV-V414-SEC6 UI)
// =============================================================================
describe('V415 Group 5 (V414 §6): Stopped Partial Content + Steered Bubble + Retry Bar Coexistence', () => {
  it('INV-V414-SEC6: timelineEntryFlags, snapshot refresh on steer/cancel, root user anchor, retry bar coexistence, and Steered/Stopped badges', async () => {
    const bots = useAppStore.getState().bots
    const bot = bots[0]!
    const sid = useAppStore.getState().sessions[0]!.session_id

    const rootUser: TimelineEntry = {
      session_id: sid,
      seq: 1,
      timestamp_ms: 1765700001000,
      kind: { kind: 'user_message', text: 'Explain Sections 1-10', mentions: [], attachments: [] },
    }
    const steeredUser: TimelineEntry = {
      session_id: sid,
      seq: 2,
      timestamp_ms: 1765700002000,
      kind: {
        kind: 'user_message',
        text: 'Add worked examples for Section 7',
        mentions: [],
        attachments: [],
        steered_turn_id: 'turn-sec6-1',
      } as TimelineEntry['kind'],
    }
    const interruptedAssistant: TimelineEntry = {
      session_id: sid,
      seq: 3,
      timestamp_ms: 1765700003000,
      kind: {
        kind: 'assistant_message',
        turn_id: 'turn-sec6-1',
        attempt_epoch: 1,
        bot_id: bot.bot_id,
        backend_id: 'codex',
        model_id: 'gpt-5',
        text: '## Section 7 partial output',
        tool_receipts: [],
        interrupted: true,
      } as TimelineEntry['kind'],
    }

    expect(getSteeredTurnId(rootUser.kind)).toBeNull()
    expect(getSteeredTurnId(steeredUser.kind)).toBe('turn-sec6-1')
    expect(isInterruptedAssistant(interruptedAssistant.kind)).toBe(true)

    // findLastUserIndexInActiveEpoch skips steered user message and anchors to root user (index 0)
    expect(findLastUserIndexInActiveEpoch([rootUser, steeredUser, interruptedAssistant])).toBe(0)

    // recordTurnSteeredEvent (injected) & noteWaveTurnSettled (cancelled) both trigger refreshSessionSnapshot
    const origRefreshSnap = useAppStore.getState().refreshSessionSnapshot
    const refreshSpy = vi.fn(async () => null)
    useAppStore.setState({ refreshSessionSnapshot: refreshSpy })
    try {
      useAppStore.getState().recordTurnSteeredEvent({
        kind: 'turn_steered',
        session_id: sid,
        turn_id: 'turn-sec6-1',
        bot_id: bot.bot_id,
        attempt_epoch: 1,
        seq: 2,
        disposition: 'injected',
        preview: 'Add worked examples',
        timestamp_ms: 1765700002000,
      })
      expect(refreshSpy).toHaveBeenCalledWith(sid)

      refreshSpy.mockClear()
      useAppStore.getState().noteWaveTurnStarted(sid, 'turn-sec6-2', {
        session_id: sid,
        turn_id: 'turn-sec6-2',
        attempt_epoch: 1,
        last_seq: 3,
        bot_id: bot.bot_id,
        backend_id: 'codex',
        model_id: 'gpt-5',
        text: 'partial',
        reasoning: '',
        tool_receipts: [],
        live_tok_per_sec: null,
        reasoning_elapsed_ms: 0,
        status: 'streaming',
        error: null,
      })
      useAppStore.getState().noteWaveTurnSettled(sid, 'turn-sec6-2', 'cancelled')
      expect(refreshSpy).toHaveBeenCalledWith(sid)
    } finally {
      useAppStore.setState({ refreshSessionSnapshot: origRefreshSnap })
    }

    // ChatMessageItem renders neutral Steered & Stopped badges
    const itemsEl = await mountNode(
      <div>
        <ChatMessageItem
          entry={steeredUser}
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
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
        <ChatMessageItem
          entry={interruptedAssistant}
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
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>,
    )
    expect(itemsEl.querySelector('[data-slot="steered-message-badge"]')?.textContent).toBe('Steered')
    expect(itemsEl.querySelector('[data-slot="interrupted-message-badge"]')?.textContent).toBe('Stopped')

    // ChatView shows retry-last-turn-bar beneath interrupted partial content
    const summary: SessionSummary = {
      ...useAppStore.getState().sessions[0]!,
      session_id: sid,
      is_running: false,
      archived: false,
    }
    await act(async () => {
      useAppStore.setState({
        activeSessionId: sid,
        sessions: [summary],
        snapshots: {
          [sid]: {
            summary,
            from_seq: 1,
            entries: [rootUser, steeredUser, interruptedAssistant],
            head_seq: 3,
            truncated: false,
            active_turns: [],
          },
        },
        liveTurns: {},
        sessionErrors: {},
      })
    })
    const chatEl = await mountNode(<ChatView macOverride={false} />)
    expect(chatEl.querySelector('[data-slot="retry-last-turn-bar"]')).not.toBeNull()
  })

  it('INV-V415-SEC6-DIRECT-STEER: handles DirectLlm Unknown(steer_seq, pending reason) -> Injected, multi-steer, out-of-order race, and turn settlement with 0 auto-resend & 0 error toast', async () => {
    const bot = useAppStore.getState().bots[0]!
    const sid = useAppStore.getState().sessions[0]!.session_id
    const origRefreshSnap = useAppStore.getState().refreshSessionSnapshot
    const refreshSpy = vi.fn(async () => null)
    const pushToastSpy = vi.spyOn(useAppStore.getState(), 'pushToast')
    const origCmd = demo.command.bind(demo)
    const sentMessages: string[] = []
    let nextSteerSeq = 0
    let deferredSteerResolve: ((res: CommandResponse) => void) | null = null

    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation((req) => {
      if (req.op === 'steer_turn') {
        nextSteerSeq += 1
        const seq = nextSteerSeq
        const reply: CommandResponse = {
          op: 'turn_steered',
          session_id: req.session_id,
          turn_id: req.turn_id,
          disposition: 'unknown',
          steer_seq: seq,
          reason: 'Queued for tool boundary, awaiting upstream acceptance',
        }
        if (seq === 4) {
          return new Promise<CommandResponse>((resolve) => {
            deferredSteerResolve = resolve
          })
        }
        return Promise.resolve(reply)
      }
      if (req.op === 'send_message') {
        sentMessages.push(req.text)
      }
      return origCmd(req)
    })

    const emptyQueue: ReturnType<typeof useAppStore.getState>['queuedMessagesBySession'][string] = []
    function QueueBarHarness() {
      const items = useAppStore((s) => s.queuedMessagesBySession[sid]) ?? emptyQueue
      const outcome = useAppStore((s) => s.lastSteerOutcomeBySession[sid] ?? null)
      const inFlight = useAppStore((s) => Boolean(s.steeringInFlightBySession[sid]))
      return (
        <ComposerQueueBar
          items={items}
          isStreaming
          steerCapability="active_tool_boundary"
          steerInFlight={inFlight}
          lastSteerOutcome={outcome}
          hasDraft={false}
          hasStashedDraft={false}
          onEdit={() => {}}
          onRemove={() => {}}
          onLiveSteer={() => {}}
          onInterruptAndRequeue={() => {}}
          onInterrupt={() => {}}
          onDismissSteerOutcome={() => useAppStore.getState().dismissSteerOutcome(sid)}
          onToggleStash={() => {}}
        />
      )
    }

    useAppStore.setState({ refreshSessionSnapshot: refreshSpy })
    try {
      const barEl = await mountNode(<QueueBarHarness />)

      // 1. Single DirectLlm steer: Unknown(steer_seq=1, pending reason) -> 0 toast, 0 queued, calm pending status
      await act(async () => {
        useAppStore.getState().applyStreamDelta({
          kind: 'turn_started',
          session_id: sid,
          turn_id: 'turn-direct-1',
          bot_id: bot.bot_id,
          attempt_epoch: 1,
          backend_id: 'anthropic-api',
          model_id: 'claude-sonnet-4-5',
          seq: 10,
          timestamp_ms: 1765700010000,
        })
      })
      let q1!: NonNullable<ReturnType<ReturnType<typeof useAppStore.getState>['enqueueComposerMessage']>>
      await act(async () => {
        q1 = useAppStore.getState().enqueueComposerMessage(sid, 'Check edge cases')!
      })
      await act(async () => {
        const disp = await useAppStore
          .getState()
          .steerActiveTurn(sid, 'turn-direct-1', q1.text, { queueItemId: q1.id })
        expect(disp).toBe('unknown')
      })

      expect(pushToastSpy).not.toHaveBeenCalled()
      expect(useAppStore.getState().queuedMessagesBySession[sid] ?? []).toHaveLength(0)
      expect(useAppStore.getState().lastSteerOutcomeBySession[sid]).toMatchObject({
        turnId: 'turn-direct-1',
        disposition: 'unknown',
        steerSeq: 1,
        pendingConfirmation: true,
      })
      const pendingBar = barEl.querySelector<HTMLElement>('[data-steer-outcome="unknown"]')!
      expect(pendingBar).not.toBeNull()
      expect(pendingBar.getAttribute('role')).toBe('status')
      expect(pendingBar.getAttribute('data-steer-pending')).toBe('true')
      expect(pendingBar.querySelector('[data-slot="dot"]')?.getAttribute('data-tone')).toBe('info')

      // Async StreamDeltaEvent::TurnSteered(injected) -> transitions unknown -> injected, clears reason, refreshes snapshot
      refreshSpy.mockClear()
      await act(async () => {
        useAppStore.getState().applyStreamDelta({
          kind: 'turn_steered',
          session_id: sid,
          turn_id: 'turn-direct-1',
          bot_id: bot.bot_id,
          attempt_epoch: 1,
          seq: 11,
          disposition: 'injected',
          preview: 'Check edge cases',
          timestamp_ms: 1765700011000,
        })
      })
      expect(refreshSpy).toHaveBeenCalledWith(sid)
      expect(useAppStore.getState().lastSteerOutcomeBySession[sid]).toMatchObject({
        turnId: 'turn-direct-1',
        disposition: 'injected',
        reason: null,
        steerSeq: 1,
        pendingConfirmation: false,
      })
      const injectedBar = barEl.querySelector<HTMLElement>('[data-steer-outcome="injected"]')!
      expect(injectedBar).not.toBeNull()
      expect(injectedBar.getAttribute('data-steer-pending')).toBeNull()
      expect(injectedBar.querySelector('[data-slot="dot"]')?.getAttribute('data-tone')).toBe('on')

      // 2. Multiple in-flight steers (seq=2 & seq=3): 1st confirms while 2nd stays pending; turn finishes without 2nd -> settles to non-pending unknown, 0 auto-resend
      await act(async () => {
        useAppStore.getState().applyStreamDelta({
          kind: 'turn_started',
          session_id: sid,
          turn_id: 'turn-direct-2',
          bot_id: bot.bot_id,
          attempt_epoch: 1,
          backend_id: 'anthropic-api',
          model_id: 'claude-sonnet-4-5',
          seq: 20,
          timestamp_ms: 1765700020000,
        })
      })
      let q2a!: NonNullable<ReturnType<ReturnType<typeof useAppStore.getState>['enqueueComposerMessage']>>
      let q2b!: NonNullable<ReturnType<ReturnType<typeof useAppStore.getState>['enqueueComposerMessage']>>
      await act(async () => {
        q2a = useAppStore.getState().enqueueComposerMessage(sid, 'First steer')!
        q2b = useAppStore.getState().enqueueComposerMessage(sid, 'Second steer')!
      })
      await act(async () => {
        await useAppStore.getState().steerActiveTurn(sid, 'turn-direct-2', q2a.text, { queueItemId: q2a.id })
        await useAppStore.getState().steerActiveTurn(sid, 'turn-direct-2', q2b.text, { queueItemId: q2b.id })
      })
      expect(useAppStore.getState().queuedMessagesBySession[sid] ?? []).toHaveLength(0)

      refreshSpy.mockClear()
      await act(async () => {
        useAppStore.getState().applyStreamDelta({
          kind: 'turn_steered',
          session_id: sid,
          turn_id: 'turn-direct-2',
          bot_id: bot.bot_id,
          attempt_epoch: 1,
          seq: 21,
          disposition: 'injected',
          preview: 'First steer',
          timestamp_ms: 1765700021000,
        })
      })
      expect(refreshSpy).toHaveBeenCalledWith(sid)
      expect(useAppStore.getState().lastSteerOutcomeBySession[sid]).toMatchObject({
        turnId: 'turn-direct-2',
        disposition: 'unknown',
        steerSeq: 3,
        pendingConfirmation: true,
      })

      // Turn finishes without 2nd steer confirmation -> settles to terminal unknown (no pending pulse), 0 auto-resend
      await act(async () => {
        useAppStore.getState().noteWaveTurnSettled(sid, 'turn-direct-2', 'completed')
      })
      expect(sentMessages).toEqual([])
      expect(useAppStore.getState().lastSteerOutcomeBySession[sid]).toMatchObject({
        turnId: 'turn-direct-2',
        disposition: 'unknown',
        steerSeq: 3,
        pendingConfirmation: false,
      })
      const settledUnknownBar = barEl.querySelector<HTMLElement>('[data-steer-outcome="unknown"]')!
      expect(settledUnknownBar.getAttribute('data-steer-pending')).toBeNull()
      expect(settledUnknownBar.querySelector('[data-slot="dot"]')?.getAttribute('data-tone')).toBe('warn')

      // 3. Out-of-order race: StreamDeltaEvent::TurnSteered(injected) arrives BEFORE CommandAck(unknown) resolves -> stays injected
      await act(async () => {
        useAppStore.getState().applyStreamDelta({
          kind: 'turn_started',
          session_id: sid,
          turn_id: 'turn-direct-3',
          bot_id: bot.bot_id,
          attempt_epoch: 1,
          backend_id: 'anthropic-api',
          model_id: 'claude-sonnet-4-5',
          seq: 30,
          timestamp_ms: 1765700030000,
        })
      })
      let q3!: NonNullable<ReturnType<ReturnType<typeof useAppStore.getState>['enqueueComposerMessage']>>
      await act(async () => {
        q3 = useAppStore.getState().enqueueComposerMessage(sid, 'Fast confirm steer')!
      })
      let steerRacePromise!: Promise<unknown>
      await act(async () => {
        steerRacePromise = useAppStore
          .getState()
          .steerActiveTurn(sid, 'turn-direct-3', q3.text, { queueItemId: q3.id })
      })
      await act(async () => {
        useAppStore.getState().applyStreamDelta({
          kind: 'turn_steered',
          session_id: sid,
          turn_id: 'turn-direct-3',
          bot_id: bot.bot_id,
          attempt_epoch: 1,
          seq: 31,
          disposition: 'injected',
          preview: 'Fast confirm steer',
          timestamp_ms: 1765700031000,
        })
      })
      await act(async () => {
        deferredSteerResolve?.({
          op: 'turn_steered',
          session_id: sid,
          turn_id: 'turn-direct-3',
          disposition: 'unknown',
          steer_seq: 4,
          reason: 'Queued for tool boundary, awaiting upstream acceptance',
        })
        await steerRacePromise
      })
      expect(useAppStore.getState().queuedMessagesBySession[sid] ?? []).toHaveLength(0)
      expect(useAppStore.getState().lastSteerOutcomeBySession[sid]).toMatchObject({
        turnId: 'turn-direct-3',
        disposition: 'injected',
        reason: null,
        steerSeq: 4,
        pendingConfirmation: false,
      })
      expect(sentMessages).toEqual([])
      expect(pushToastSpy).not.toHaveBeenCalled()
    } finally {
      cmdSpy.mockRestore()
      useAppStore.setState({ refreshSessionSnapshot: origRefreshSnap })
    }
  })
})

// =============================================================================
// Group 6 — V414 §7 (INV-V414-SEC7-01..10)
// =============================================================================
describe('V415 Group 6 (V414 §7): Sidebar Hover Overlays, Narrow Layout, 1-Click Steer & Quick Engine Switch', () => {
  it('INV-V414-SEC7-01..04: SidebarProjectRow & SidebarSessionsList use absolute hover overlays; ShadowPrecompactBadge keeps DOM text', async () => {
    const scope = {
      kind: 'directory' as const,
      scope_id: 'ws-ja-folder',
      dir_hash: 'c'.repeat(64),
      display_name: 'project-alpha',
    }
    const projEl = await mountNode(
      <SidebarProjectRow
        item={{
          scopeId: scope.scope_id,
          displayName: 'project-alpha',
          kind: 'directory',
          source: 'bound_workspace',
          workspace: scope,
          project: null,
          branch: null,
          linkedSessionCount: 1,
          worktreeCount: 1,
          dirtyCount: 0,
          pinned: false,
          defaultBotId: null,
        }}
        selected={false}
        externalEditorLabel="Open in Editor"
        onSelect={() => {}}
        onOpenBuiltinIde={() => {}}
        onOpenExternalEditor={() => {}}
        onOpenExternalTerminal={() => {}}
        onNewChat={() => {}}
        onTogglePin={() => {}}
        onEdit={() => {}}
        onRemove={() => {}}
        onSaveWorkspace={() => {}}
        onUnbindWorkspace={() => {}}
      />,
    )
    const actionsOverlay = projEl.querySelector<HTMLElement>(`[data-sidebar-project-actions="${scope.scope_id}"]`)!
    expect(actionsOverlay).not.toBeNull()
    expect(actionsOverlay.className).toContain('absolute')
    expect(actionsOverlay.className).toContain('right-1')
    expect(projEl.querySelector(`[data-sidebar-project-builtin-ide="${scope.scope_id}"]`)).not.toBeNull()

    // SidebarSessionsList uses absolute hover overlay & retains pinned indicator
    const sess = useAppStore.getState().sessions[0]!
    await act(async () => {
      useAppStore.setState({
        sessions: [{ ...sess, pinned: true }],
        pinnedSessionIds: [sess.session_id],
      })
    })
    const sessEl = await mountNode(<SidebarSessionsList />)
    const sessActions = sessEl.querySelector<HTMLElement>(`[data-sidebar-session-actions="${sess.session_id}"]`)!
    expect(sessActions.className).toContain('absolute')
    expect(sessEl.querySelector(`[data-session-pinned-indicator="${sess.session_id}"]`)).not.toBeNull()

    // ShadowPrecompactBadge preserves full textContent while hiding labels at narrow widths
    await act(async () => {
      useAppStore.setState({
        shadowPrecompactBySession: {
          [sess.session_id]: [
            {
              session_id: sess.session_id,
              bot_id: useAppStore.getState().bots[0]!.bot_id,
              profile: 'open_ai_in_memory',
              phase: 'ready',
              updated_at_ms: 1765700000000,
            },
          ],
        },
      })
    })
    const badgeEl = await mountNode(<ShadowPrecompactBadge sessionId={sess.session_id} />)
    const badge = badgeEl.querySelector<HTMLElement>('[data-slot="shadow-precompact-badge"]')!
    expect(badge.textContent).toContain('OpenAI 5m')
    expect(badge.innerHTML).toContain('@[460px]:inline')
    expect(badge.innerHTML).toContain('@[560px]:inline')
  })

  it('INV-V414-SEC7-05..07: ChatComposer 1-click Live Steer / Interrupt+Requeue / Queue & icon-button === 1 lock', async () => {
    const sid = useAppStore.getState().sessions[0]!.session_id
    const bot = useAppStore.getState().bots[0]!
    const baseBackend = useAppStore.getState().backends[0]!
    const makeBackend = (cap: AgentBackendStatus['steer_capability']): AgentBackendStatus => ({
      ...baseBackend,
      backend_id: `eng-${cap}`,
      kind: 'cli',
      display_name: `Engine ${cap}`,
      available_models: ['model-1'],
      ui_status: { primary: 'ready', sub_badges: [] },
      dispatch_readiness: 'ready_direct',
      steer_capability: cap,
    })

    const origSteer = useAppStore.getState().steerActiveTurn
    const origInterrupt = useAppStore.getState().interruptAndRequeueQueued
    const steerSpy = vi.fn(async () => null)
    const interruptSpy = vi.fn(async () => true)
    useAppStore.setState({ steerActiveTurn: steerSpy, interruptAndRequeueQueued: interruptSpy })

    const textareaRef = { current: null as HTMLTextAreaElement | null }
    const renderComposer = async (cap: AgentBackendStatus['steer_capability'], draftText: string) => {
      const backend = makeBackend(cap)
      await act(async () => {
        useAppStore.setState({
          backends: [backend],
          draftsBySession: { [sid]: draftText },
          liveTurns: {
            [sid]: {
              session_id: sid,
              turn_id: 'turn-live-7c',
              attempt_epoch: 1,
              last_seq: 1,
              bot_id: bot.bot_id,
              backend_id: backend.backend_id,
              model_id: 'model-1',
              text: 'streaming...',
              reasoning: '',
              tool_receipts: [],
              live_tok_per_sec: null,
              reasoning_elapsed_ms: 0,
              status: 'streaming',
              error: null,
            },
          },
        })
      })
      return mountNode(
        <ChatComposer
          sessionId={sid}
          mac
          isTauriMode={false}
          liveTurnActive
          workspace={{ kind: 'unbound' }}
          observedWorkspacePaths={[]}
          activeGroup={null}
          activeGroupMembers={[]}
          activeBackend={backend}
          activeModel="model-1"
          backendPopoverOpen={false}
          onBackendPopoverOpenChange={() => {}}
          onPopoverCloseAutoFocus={() => {}}
          textareaRef={textareaRef}
          onOpenFilePicker={() => {}}
          onSend={async () => {}}
          onBackendSelect={() => {}}
          onIngestCandidates={async () => {}}
        />,
      )
    }

    // 1. Empty draft -> 0 steer/queue buttons
    const emptyEl = await renderComposer('active_tool_boundary', '')
    expect(emptyEl.querySelector('[data-steer-action]')).toBeNull()
    expect(emptyEl.querySelector('[data-composer-queue-btn]')).toBeNull()

    // 2. active_tool_boundary + draft -> live_steer button + bottom bar icon-button === 1
    const liveEl = await renderComposer('active_tool_boundary', 'Focus on benchmarks')
    const bottomBar = liveEl.querySelector('[data-slot="composer-bottom-bar"]')!
    expect(bottomBar.querySelectorAll('[data-slot="icon-button"]').length).toBe(1)
    const liveSteerBtn = liveEl.querySelector<HTMLButtonElement>('[data-composer-live-steer-btn][data-steer-action="live_steer"]')!
    expect(liveSteerBtn).not.toBeNull()
    await act(async () => {
      liveSteerBtn.click()
    })
    expect(steerSpy).toHaveBeenCalledTimes(1)

    // 3. cancel_and_requeue + draft -> interrupt button
    const cancelEl = await renderComposer('cancel_and_requeue', 'Switch to Rust')
    const interruptBtn = cancelEl.querySelector<HTMLButtonElement>('[data-composer-interrupt-steer-btn][data-steer-action="cancel_and_requeue"]')!
    expect(interruptBtn).not.toBeNull()
    await act(async () => {
      interruptBtn.click()
    })
    expect(interruptSpy).toHaveBeenCalledTimes(1)

    // 4. unsupported + draft -> 0 [data-steer-action], renders [data-composer-queue-btn]
    const unsupEl = await renderComposer('unsupported', 'Next question')
    expect(unsupEl.querySelector('[data-steer-action]')).toBeNull()
    expect(unsupEl.querySelector('[data-composer-queue-btn]')).not.toBeNull()
    await act(async () => {
      useAppStore.setState({ steerActiveTurn: origSteer, interruptAndRequeueQueued: origInterrupt })
    })
  })

  it('INV-V414-SEC7-08..10: RouteTargetCascader quick-switch bar excludes Offline demo, remembers last model, and preserves fixed height', async () => {
    const baseBackend = useAppStore.getState().backends[0]!
    const backends: AgentBackendStatus[] = [
      {
        ...baseBackend,
        backend_id: 'codex',
        kind: 'cli',
        display_name: 'Codex',
        available_models: ['gpt-5', 'gpt-5-mini'],
        ui_status: { primary: 'ready', sub_badges: [] },
        dispatch_readiness: 'ready_direct',
        steer_capability: 'overlapping_prompt',
      },
      {
        ...baseBackend,
        backend_id: 'agy',
        kind: 'cli',
        display_name: 'Agy',
        available_models: ['agy-pro', 'agy-flash'],
        ui_status: { primary: 'ready', sub_badges: [] },
        dispatch_readiness: 'ready_direct',
        steer_capability: 'active_tool_boundary',
      },
      {
        ...baseBackend,
        backend_id: 'offline-demo',
        kind: 'cli',
        display_name: 'Offline demo',
        available_models: ['demo-v1'],
        ui_status: { primary: 'ready', sub_badges: [] },
        dispatch_readiness: 'ready_demo',
        steer_capability: 'unsupported',
      },
    ]

    const onChange = vi.fn()
    const el = await mountNode(
      <RouteTargetCascader
        variant="capsule"
        backends={backends}
        backendId="codex"
        modelId="gpt-5"
        effort={null}
        onChange={onChange}
      />,
    )
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-route-cascader-trigger]')!.click()
    })

    const portal = document.querySelector<HTMLElement>('[data-route-cascader-portal="true"]')!
    expect(portal).not.toBeNull()
    expect(portal.style.height).toBe('396px')
    expect(portal.style.maxHeight).toBe('')

    const quickBar = portal.querySelector<HTMLElement>('[data-slot="cascader-quick-switch"]')!
    expect(quickBar).not.toBeNull()
    expect(quickBar.querySelector('[data-cascader-quick-engine="codex"]')).not.toBeNull()
    expect(quickBar.querySelector('[data-cascader-quick-engine="agy"]')).not.toBeNull()
    expect(quickBar.querySelector('[data-cascader-quick-engine="offline-demo"]')).toBeNull()

    // Click Agy quick engine -> commits in 1 click and closes popover
    await act(async () => {
      quickBar.querySelector<HTMLButtonElement>('[data-cascader-quick-engine="agy"]')!.click()
    })
    expect(onChange).toHaveBeenCalledWith(
      expect.objectContaining({ backendId: 'agy', modelId: 'agy-pro' }),
    )
    expect(document.querySelector('[data-route-cascader-portal="true"]')).toBeNull()

    // Hidden during liveTurnActive -> height stays fixed 360px
    const elLive = await mountNode(
      <RouteTargetCascader
        variant="capsule"
        backends={backends}
        backendId="codex"
        modelId="gpt-5"
        effort={null}
        liveTurnActive
        onChange={onChange}
      />,
    )
    await act(async () => {
      elLive.querySelector<HTMLButtonElement>('[data-route-cascader-trigger]')!.click()
    })
    const livePortal = document.querySelector<HTMLElement>('[data-route-cascader-portal="true"]')!
    expect(livePortal.querySelector('[data-slot="cascader-quick-switch"]')).toBeNull()
    expect(livePortal.style.height).toBe('360px')
  })
})

// =============================================================================
// Group 7 — 4.15.0 Version Parity, 7-Locale 3,224-Key Symmetry & store.ts Cap
// =============================================================================
describe('V415 Group 7: 4.17.0 Version Parity, 7-Locale 3,233-Key Symmetry & Governance', () => {
  it('enforces 4.17.0 version parity, 7-locale 3,233-key symmetry, placeholder parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and store.ts <= 4276L', async () => {
    expect(DEFAULT_APP_VERSION).toBe('4.17.0')
    expect(APP_VERSION).toBe('4.17.0')
    expect(uiPackageJson.version).toBe('4.17.0')

    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3233)

    const v415Keys = [
      'bots.createManualGroupTitle',
      'bots.createManualGroupDesc',
      'bots.createManualGroupNamePlaceholder',
      'bots.createManualGroupMembersLabel',
      'bots.createManualGroupSearchPlaceholder',
      'bots.createManualGroupNoBots',
      'bots.createManualGroupNoMatches',
      'bots.createManualGroupLeadPlaceholder',
      'bots.createManualGroupConfirm',
      'hexCli.manualCmdUnavailable',
      'hexCli.ephemeralBundleHint',
      'hexCli.notOnPathHint',
      'git.scStashPartialCleanupNotice',
      'git.scStashPartialCleanupGeneric',
      'chat.steeredBadge',
      'chat.stoppedBadge',
      'cascader.quickSwitchLabel',
      'composerQueue.queueAction',
      'composerQueue.directSteerTooltip',
    ] as const

    for (const [locale, data] of Object.entries(ALL_LOCALES)) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3233)
      expect(keys, `${locale} exact key parity`).toEqual(enKeys)
      for (const k of v415Keys) {
        const v = flat[k]
        expect(v, `${locale}.${k} present`).toBeTruthy()
        expect(extractPlaceholders(v), `${locale}.${k} placeholders`).toEqual(
          extractPlaceholders(enFlat[k]),
        )
        expect(FORBIDDEN_RE.test(v), `${locale}.${k} FORBIDDEN_RE`).toBe(false)
      }
      if ((LATIN_LOCALES as readonly string[]).includes(locale)) {
        expect(CJK_RE.test(JSON.stringify(data)), `${locale} Latin CJK leak`).toBe(false)
      }
    }

    const storeLines = (await readSrcRelative('./store.ts')).split('\n').length - 1
    expect(storeLines).toBeLessThanOrEqual(4276)
  })
})
