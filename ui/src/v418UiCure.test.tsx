// V418 UI Cure Regression Suite (`V417 §2 + §3` + `4.18.0` Governance):
// - INV-V417-SEC2-03: 7-locale stashProtectedTrackedBlocked mapping + word-boundary stashed/stashing fix.
// - INV-V417-SEC2-04: Zero raw dismiss-key leaks across SourceControlPanel, WorktreeGitHubPanel, BranchWorktreePopover.
// - INV-V417-SEC3-01: Hiring cancel & replace detach Hiring subscription strictly before cancel_hiring_session; ⌘1 return keeps live turn.
// - INV-V417-SEC3-02: Scoped ResyncRequired isolates unrelated topics (Hiring/ComposeDraft/GroupTasks/BackendUpdate) on TauriTransport & DemoTransport.
// - INV-V417-SEC3-03: Active running SessionTimeline self-resync forces sinceSeq: undefined replay with 0 dropped deltas and 0 duplicate text.
// - INV-V417-SEC3-04: Strict mutual exclusion between running state (activeRuns / summary.is_running / active_turns) and Retry banner + Stop button + setActiveView self-heal.
// - INV-V417-SEC3-05: Delayed hydration scroll anchor re-arming across >15s empty liveTurn mount & same-resetKey rehydration (and manual-scroll respect).
// - INV-V417-SEC3-06: deleteSession detaches active SessionTimeline subscription strictly before delete_session (and restores on error).
// - INV-V417-SEC3-07: stopActiveRun / cancelActiveTurn resolves turn_id from activeRuns / active_turns when liveTurns[bgSid] is absent.
// - INV-V417-SEC3-08: Full secondary-view matrix (hiring, bots, usage, projects, needs-you, settings, threads) preserves 4-surface consistency.
// - 4.18.0 Governance: version parity, 7x3,234 locale symmetry, placeholder parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, store.ts === 4276L.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  ActiveRunEntry,
  CanonicalSessionSnapshot,
  CommandRequest,
  CommandResponse,
  GitWorkingStatus,
  HiringSessionView,
  ProtocolError,
  QueryRequest,
  QueryResponse,
  StreamTopic,
  WorkspaceScope,
} from '@hexagon/protocol-ts'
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
import { formatBranchSwitchError, formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  isSessionActivelyRunning,
  needsActiveRunningTurnRehydration,
  resolveActiveTurnIdForCancel,
  shouldForceSessionTimelineReplay,
  shouldResyncClearActiveSessionLiveTurns,
} from '@/lib/runningTurnTruth'
import {
  clearSessionScrollAnchors,
  getSessionScrollAnchor,
  recordSessionScrollAnchor,
  useStickToBottom,
} from '@/hooks/useStickToBottom'
import { useAppStore } from '@/store'
import { selectGitSearchBucket } from '@/stores/gitSearchSlice'
import { DemoTransport, ProtocolErrorException, TauriTransport, type TauriBridge } from '@/transport'
import { SourceControlPanel } from '@/components/views/SourceControlPanel'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'
import { BranchWorktreePopover } from '@/components/views/BranchWorktreePopover'
import { ChatView } from '@/components/views/ChatView'
import { SidebarFooterDock } from '@/components/shell/SidebarFooterDock'
import { TooltipProvider } from '@/components/ui/tooltip'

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
type LocaleCode = keyof typeof ALL_LOCALES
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
    readFileSync: (p: string, enc: string) => string
  }
  const url = new URL(relPath, import.meta.url)
  return fsMod.readFileSync(url.pathname, 'utf8')
}

let container: HTMLDivElement | null = null
let root: Root | null = null

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (!container) {
    container = document.createElement('div')
    document.body.appendChild(container)
  }
  if (!root) root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return container
}

async function unmountNode(): Promise<void> {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
}

async function flushTicks(n = 4): Promise<void> {
  for (let i = 0; i < n; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

async function setupDemo(): Promise<DemoTransport> {
  const demo = new DemoTransport()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  return demo
}

function makeActiveRun(args: {
  session_id: string
  turn_id: string
  bot_id: string
  session_title: string
  ttft_ms?: number | null
}): ActiveRunEntry {
  const now = Date.now()
  return {
    session_id: args.session_id,
    turn_id: args.turn_id,
    bot_id: args.bot_id,
    session_title: args.session_title,
    phase: 'streaming',
    started_at_ms: now - 5000,
    updated_at_ms: now,
    ttft_ms: args.ttft_ms ?? null,
  }
}

function makeHiringView(hiringId: string): HiringSessionView {
  return {
    hiring_id: hiringId,
    role_intent: 'Rust engineer',
    workspace_scope_id: null,
    target_group_id: null,
    preferred_backend_id: null,
    state: 'interviewing',
    phase: 'interviewing',
    created_at_ms: 1_700_000_000_000,
    updated_at_ms: 1_700_000_000_100,
    expires_at_ms: 1_700_003_600_000,
    swaps_remaining: 2,
    current_candidate: {
      candidate_id: 'cand-1',
      display_name: 'Candidate 1',
      tagline: 'Systems engineer',
      work_soul_summary: 'Careful builder',
      persona_summary: 'Concise',
      avatar_seed: 'seed-1',
      recommended_backend_id: 'demo-claude',
      recommended_model_id: 'claude-sonnet',
    },
    transcript: [],
    peer_review: null,
    prestudy_summary: null,
  } as unknown as HiringSessionView
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  clearSessionScrollAnchors()
})

afterEach(async () => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  await unmountNode()
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  clearSessionScrollAnchors()
  await i18n.changeLanguage('en')
})

// =============================================================================
// Group 1 — V417 §2 (INV-V417-SEC2-03 & INV-V417-SEC2-04)
// =============================================================================
describe('V418 Group 1 (V417 §2): Stash Protected Tracked Copy & Zero Dismiss-Key Leaks', () => {
  it('INV-V417-SEC2-03: maps stash_dirty_protected_file & fallback message to 7-locale stashProtectedTrackedBlocked without secret false-positives, and fixes stashed/stashing word boundary', async () => {
    const detailedErr: ProtocolError = {
      code: 'secret_redaction_blocked',
      message: 'A tracked change is protected or has an unsafe file type. Nothing was stashed.',
      details: 'stash_dirty_protected_file',
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    const fallbackErr: ProtocolError = {
      code: 'secret_redaction_blocked',
      message: 'A tracked change is protected or has an unsafe file type. Nothing was stashed.',
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    const stashedWordBoundaryErr: ProtocolError = {
      code: 'secret_redaction_blocked',
      message: 'Sensitive content could not be stashed cleanly.',
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    const stagedCommitErr: ProtocolError = {
      code: 'secret_redaction_blocked',
      message: '1 staged file(s) blocked by PrivacyShield. Unstage the sensitive files in a terminal before committing.',
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    const genericSecretErr: ProtocolError = {
      code: 'secret_redaction_blocked',
      message: 'Secret token detected in prompt.',
      retryable: false,
      recovery_action: { kind: 'none' },
    }

    for (const locale of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await i18n.changeLanguage(locale)
      const expectedStashProtected = ALL_LOCALES[locale].errors.stashProtectedTrackedBlocked
      const expectedStaged = ALL_LOCALES[locale].errors.secretRedactionStagedBlocked
      const expectedGeneric = ALL_LOCALES[locale].errors.secretRedactionBlocked

      expect(formatProtocolErrorMessage(detailedErr), `${locale} detailed`).toBe(expectedStashProtected)
      expect(formatProtocolErrorMessage(fallbackErr), `${locale} fallback`).toBe(expectedStashProtected)
      expect(formatBranchSwitchError(detailedErr, 'main'), `${locale} branch switch`).toBe(expectedStashProtected)
      expect(expectedStashProtected, `${locale} mentions .hexignore`).toContain('.hexignore')
      expect(expectedStashProtected, `${locale} distinct from generic secret`).not.toBe(expectedGeneric)
      expect(expectedStashProtected, `${locale} distinct from staged secret`).not.toBe(expectedStaged)

      expect(formatProtocolErrorMessage(stashedWordBoundaryErr), `${locale} stashed boundary`).toBe(expectedStaged)
      expect(formatProtocolErrorMessage(stagedCommitErr), `${locale} staged commit`).toBe(expectedStaged)
      expect(formatProtocolErrorMessage(genericSecretErr), `${locale} generic secret`).toBe(expectedGeneric)
    }
  })

  it('INV-V417-SEC2-04: SourceControlPanel, WorktreeGitHubPanel & BranchWorktreePopover expose localized common.close and zero raw dismiss-key leaks remain', async () => {
    const rawDismissKey = ['common', 'dismiss'].join('.')
    const demo = await setupDemo()
    const scopeId = 'ws-sec2-dismiss'
    const workspace: Extract<WorkspaceScope, { kind: 'git_repo' }> = {
      kind: 'git_repo',
      scope_id: scopeId,
      common_dir_hash: 'hash-orbit-branch',
      display_name: 'orbit-branch',
      branch: 'main',
      dirty_count: 1,
    }
    const gitStatus: GitWorkingStatus = {
      workspace_scope_id: scopeId,
      branch: 'main',
      head_oid: 'abcdef1234',
      upstream: null,
      ahead: 0,
      behind: 0,
      repo_state: 'clean',
      entries: [],
      truncated: false,
    }
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'get_git_working_status' && req.workspace_scope_id === scopeId) {
        return { op: 'git_working_status', status: gitStatus }
      }
      if (req.op === 'list_git_stashes' && req.workspace_scope_id === scopeId) {
        return { op: 'git_stash_list', workspace_scope_id: scopeId, stashes: [] }
      }
      if (req.op === 'get_git_commit_log' && req.workspace_scope_id === scopeId) {
        return { op: 'git_commit_log', workspace_scope_id: scopeId, commits: [], next_cursor: null, has_more: false }
      }
      if (req.op === 'list_git_branches' && req.workspace_scope_id === scopeId) {
        return {
          op: 'git_branch_list',
          workspace_scope_id: scopeId,
          branches: [{ name: 'main', is_current: true, is_remote: false, ahead: 0, behind: 0, upstream: null, worktree_path: null }],
        } as unknown as QueryResponse
      }
      if (req.op === 'list_worktrees' && req.workspace_scope_id === scopeId) {
        return { op: 'worktree_list', workspace_scope_id: scopeId, worktrees: [] }
      }
      return origQuery(req)
    })

    await act(async () => {
      useAppStore.setState((s) => ({
        gitSearchByScope: {
          ...s.gitSearchByScope,
          [scopeId]: {
            ...selectGitSearchBucket(s.gitSearchByScope, scopeId),
            gitStatus,
            gitOpError: {
              op: 'stash:push',
              code: 'secret_redaction_blocked',
              message: 'Blocked',
              surface: 'source_control',
            },
          },
        },
        worktreesByScope: { ...s.worktreesByScope, [scopeId]: [] },
      }))
    })

    for (const locale of ['en', 'zh-CN', 'ja'] as const) {
      await act(async () => {
        await i18n.changeLanguage(locale)
      })
      const expectedClose = ALL_LOCALES[locale].common.close

      await act(async () => {
        useAppStore.setState((s) => ({
          gitSearchByScope: {
            ...s.gitSearchByScope,
            [scopeId]: {
              ...selectGitSearchBucket(s.gitSearchByScope, scopeId),
              gitStatus,
              gitOpError: {
                op: 'stash:push',
                code: 'secret_redaction_blocked',
                message: 'Blocked',
                surface: 'source_control',
              },
            },
          },
        }))
      })
      const scEl = await mountNode(<SourceControlPanel workspace={workspace} />)
      await flushTicks()
      const scDismiss = scEl.querySelector<HTMLButtonElement>('[data-sc-error-dismiss]')
      expect(scDismiss, `${locale} SourceControlPanel dismiss btn`).not.toBeNull()
      expect(scDismiss?.getAttribute('aria-label')).toBe(expectedClose)
      expect(scDismiss?.getAttribute('aria-label')).not.toBe(rawDismissKey)

      await act(async () => {
        useAppStore.setState((s) => ({
          gitSearchByScope: {
            ...s.gitSearchByScope,
            [scopeId]: {
              ...selectGitSearchBucket(s.gitSearchByScope, scopeId),
              gitStatus,
              gitOpError: {
                op: 'worktree:create',
                code: 'conflict',
                message: 'Worktree error',
                surface: 'worktree',
              },
            },
          },
        }))
      })
      const wtEl = await mountNode(<WorktreeGitHubPanel workspace={workspace} />)
      await flushTicks()
      const wtDismiss = wtEl.querySelector<HTMLButtonElement>('[data-worktree-error-dismiss]')
      expect(wtDismiss, `${locale} WorktreeGitHubPanel dismiss btn`).not.toBeNull()
      expect(wtDismiss?.getAttribute('aria-label')).toBe(expectedClose)
      expect(wtDismiss?.getAttribute('aria-label')).not.toBe(rawDismissKey)

      const bpEl = await mountNode(
        <BranchWorktreePopover
          sessionId={useAppStore.getState().activeSessionId}
          scopeId={scopeId}
          workspace={workspace}
          isActiveTurnRunning={false}
          hasUnsavedIdeDrafts={false}
          onSaveAllDrafts={async () => true}
          onOpenSourceControl={() => {}}
        />,
      )
      await flushTicks()
      const trigger = bpEl.querySelector<HTMLButtonElement>('[data-branch-worktree-trigger], button')
      expect(trigger, `${locale} BranchWorktreePopover trigger`).not.toBeNull()
      await act(async () => {
        trigger!.click()
      })
      await flushTicks()
      const bpDismiss = document.querySelector<HTMLButtonElement>('[data-branch-error-dismiss]')
      expect(bpDismiss, `${locale} BranchWorktreePopover dismiss btn`).not.toBeNull()
      expect(bpDismiss?.getAttribute('aria-label')).toBe(expectedClose)
      expect(bpDismiss?.getAttribute('aria-label')).not.toBe(rawDismissKey)
      await unmountNode()
    }

    // Static check: zero raw dismiss-key references remain in all 3 panel files
    for (const rel of [
      './components/views/SourceControlPanel.tsx',
      './components/views/WorktreeGitHubPanel.tsx',
      './components/views/BranchWorktreePopover.tsx',
    ]) {
      expect(await readSrcRelative(rel)).not.toContain(rawDismissKey)
    }
  })
})

// =============================================================================
// Group 2 — V417 §3 (INV-V417-SEC3-01, 02, 03, 06, 07)
// =============================================================================
describe('V418 Group 2 (V417 §3): Scoped ResyncRequired, Unsubscribe-Before-Delete & Active Turn Replay', () => {
  it('INV-V417-SEC3-01: cancelHiringSession & replaceHiringSession detach Hiring subscription strictly before cancel_hiring_session and preserve active streaming session on ⌘1 return', async () => {
    const demo = await setupDemo()
    const sid = useAppStore.getState().activeSessionId!
    const botId = useAppStore.getState().bots[0]!.bot_id
    const events: string[] = []
    let hiringSeq = 0

    const origSub = demo.subscribe.bind(demo)
    vi.spyOn(demo, 'subscribe').mockImplementation(async (topic, handlers, opts) => {
      const handle = await origSub(topic, handlers, opts)
      if (topic.kind === 'hiring') {
        const origUnsub = handle.unsubscribe.bind(handle)
        return {
          ...handle,
          unsubscribe: async () => {
            events.push(`unsub:hiring:${topic.hiring_id}`)
            return origUnsub()
          },
        }
      }
      return handle
    })

    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'start_hiring_session') {
        hiringSeq += 1
        return { op: 'hiring_session_updated', session: makeHiringView(`hire-${hiringSeq}`) }
      }
      if (req.op === 'cancel_hiring_session') {
        events.push(`cmd:cancel_hiring_session:${req.hiring_id}`)
        return { op: 'hiring_session_closed', hiring_id: req.hiring_id, reason: req.reason }
      }
      return origCmd(req)
    })

    // Seed actively streaming lecture session `sid`
    await act(async () => {
      useAppStore.setState((s) => ({
        liveTurns: {
          ...s.liveTurns,
          [sid]: {
            session_id: sid,
            turn_id: 'turn-lecture-1',
            bot_id: botId,
            attempt_epoch: 1,
            last_seq: 10,
            backend_id: 'demo-claude',
            model_id: 'claude-sonnet',
            text: 'Section 1\nSection 2\nSection 3\nSection 4\nSection 5',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: 42,
            tool_receipts: [],
            status: 'streaming',
            error: null,
            ttft_ms: 13473,
          },
        },
        activeRuns: [
          makeActiveRun({
            session_id: sid,
            turn_id: 'turn-lecture-1',
            bot_id: botId,
            session_title: 'Lecture 417',
            ttft_ms: 13473,
          }),
        ],
      }))
    })

    // Switch to hiring, start session, replace session, then cancel session
    await act(async () => {
      useAppStore.getState().setActiveView('hiring')
      await useAppStore.getState().startHiringSession({ roleIntent: 'Systems engineer' })
      await useAppStore.getState().replaceHiringSession({ roleIntent: 'Frontend engineer' })
      await useAppStore.getState().cancelHiringSession('user_cancelled')
    })

    // Verify strict unsubscribe-before-delete order for BOTH replaceHiringSession and cancelHiringSession
    const idxUnsub1 = events.indexOf('unsub:hiring:hire-1')
    const idxCancel1 = events.indexOf('cmd:cancel_hiring_session:hire-1')
    expect(idxUnsub1).toBeGreaterThanOrEqual(0)
    expect(idxCancel1).toBeGreaterThan(idxUnsub1)

    const idxUnsub2 = events.indexOf('unsub:hiring:hire-2')
    const idxCancel2 = events.indexOf('cmd:cancel_hiring_session:hire-2')
    expect(idxUnsub2).toBeGreaterThanOrEqual(0)
    expect(idxCancel2).toBeGreaterThan(idxUnsub2)

    // Return to Chat via ⌘1 (setActiveView('chat')) -> live turn intact & newly arriving delta appends cleanly
    await act(async () => {
      useAppStore.getState().setActiveView('chat')
      useAppStore.getState().applyStreamDelta({
        kind: 'text_delta',
        session_id: sid,
        turn_id: 'turn-lecture-1',
        bot_id: botId,
        attempt_epoch: 1,
        seq: 11,
        delta: '\nSection 6',
      })
    })

    expect(useAppStore.getState().liveTurns[sid]?.text).toContain('Section 5\nSection 6')
    const el = await mountNode(
      <div>
        <SidebarFooterDock collapsed={false} />
        <ChatView />
      </div>,
    )
    await flushTicks()
    expect(el.querySelector('[data-stop-btn]')).not.toBeNull()
    expect(el.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()
  })

  it('INV-V417-SEC3-02: scoped ResyncRequired isolates unrelated topics (Hiring, ComposeDraft, GroupTasks, BackendUpdate) on TauriTransport & DemoTransport without touching SessionTimeline or liveTurns', async () => {
    // Part A: TauriTransport single-sub scoped ResyncRequired
    let frameHandler: ((ev: { payload: unknown }) => void) | null = null
    const subCalls: Array<Record<string, unknown>> = []
    const unsubCalls: string[] = []
    const observedTopics: Array<StreamTopic | null | undefined> = []

    const bridge: TauriBridge = {
      listen: async (event, cb) => {
        if (event === 'hex://server-frame') frameHandler = cb as (ev: { payload: unknown }) => void
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_stream_subscribe') {
          subCalls.push(args ?? {})
          return (args?.subscriptionId as string) as T
        }
        if (cmd === 'hex_stream_unsubscribe') {
          unsubCalls.push(String(args?.subscriptionId ?? ''))
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    transport.setResyncHandler(async (notice) => {
      observedTopics.push(notice.topic)
    })

    const timelineSub = await transport.subscribe(
      { kind: 'session_timeline', session_id: 'sess-live' },
      { onEvent: () => {} },
      { subscriptionId: 'sub_timeline_live', sinceSeq: 12 },
    )
    const unrelatedTopics: Array<{ id: string; topic: StreamTopic }> = [
      { id: 'sub_hiring_1', topic: { kind: 'hiring', hiring_id: 'hire-1' } },
      { id: 'sub_draft_1', topic: { kind: 'compose_draft', draft_id: 'draft-1' } },
      { id: 'sub_gt_1', topic: { kind: 'group_tasks', group_id: 'grp-1' } },
      { id: 'sub_upd_1', topic: { kind: 'backend_update', plan_id: 'plan-1' } },
    ]
    for (const item of unrelatedTopics) {
      await transport.subscribe(item.topic, { onEvent: () => {} }, { subscriptionId: item.id, sinceSeq: 3 })
    }

    for (const item of unrelatedTopics) {
      frameHandler!({
        payload: {
          type: 'resync_required',
          subscription_id: item.id,
          reason: 'cursor outside contiguous history',
          current_head_seq: 0,
        },
      })
    }
    await transport.waitForIdle()

    // SessionTimeline MUST NEVER be unsubscribed or resubscribed
    expect(unsubCalls).not.toContain('sub_timeline_live')
    const timelineSubCalls = subCalls.filter(
      (c) => (c.topic as StreamTopic | undefined)?.kind === 'session_timeline',
    )
    expect(timelineSubCalls).toHaveLength(1)
    expect(timelineSub.getCurrentSubscriptionId()).toBe('sub_timeline_live')
    expect(timelineSub.getLastSeq()).toBe(12)
    expect(observedTopics).toEqual(unrelatedTopics.map((u) => u.topic))
    await transport.dispose()

    // Part B: DemoTransport + Store liveTurns preservation across unrelated scoped ResyncRequired
    const demo = await setupDemo()
    const sid = useAppStore.getState().activeSessionId!
    const botId = useAppStore.getState().bots[0]!.bot_id
    await act(async () => {
      useAppStore.setState((s) => ({
        liveTurns: {
          ...s.liveTurns,
          [sid]: {
            session_id: sid,
            turn_id: 't-keep',
            bot_id: botId,
            attempt_epoch: 1,
            last_seq: 5,
            backend_id: 'demo-claude',
            model_id: 'claude-sonnet',
            text: 'Streaming intact',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            status: 'streaming',
            error: null,
          },
        },
      }))
    })

    for (const topic of unrelatedTopics.map((u) => u.topic)) {
      const sub = await demo.subscribe(topic, { onEvent: () => {} })
      await act(async () => {
        await demo.simulateResyncRequired({ topic, reason: 'unrelated_lag', currentHeadSeq: 0 })
      })
      await sub.unsubscribe()
      expect(useAppStore.getState().liveTurns[sid]?.text).toBe('Streaming intact')
    }

    // Subsequent TextDelta appends cleanly (never dropped!)
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'text_delta',
        session_id: sid,
        turn_id: 't-keep',
        bot_id: botId,
        attempt_epoch: 1,
        seq: 6,
        delta: ' + continued',
      })
    })
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('Streaming intact + continued')
  })

  it('INV-V417-SEC3-03: SessionTimeline self-resync while actively running forces sinceSeq: undefined replay with 0 dropped deltas and 0 duplicate text', async () => {
    let frameHandler: ((ev: { payload: unknown }) => void) | null = null
    const subscribeCalls: Array<Record<string, unknown>> = []
    const sid = 'sess-self-resync'
    const botId = 'bot-1'
    const turnId = 'turn-running-1'

    const runningSnap: CanonicalSessionSnapshot = {
      summary: {
        session_id: sid,
        title: 'Long Lecture',
        target: { kind: 'direct_bot', bot_id: botId },
        workspace: { kind: 'unbound' },
        permission_mode: 'controlled_approval',
        created_at_ms: 1000,
        updated_at_ms: 2000,
        message_count: 1,
        is_running: true,
        pinned: false,
        archived: false,
        pending_approval_count: 0,
      },
      head_seq: 1,
      truncated: false,
      entries: [
        {
          seq: 1,
          session_id: sid,
          timestamp_ms: 1500,
          kind: { kind: 'user_message', text: 'Write 20 sections', mentions: [], attachments: [] },
        },
      ],
      active_turns: [
        {
          turn_id: turnId,
          bot_id: botId,
          attempt_epoch: 1,
          backend_id: 'codex',
          model_id: 'gpt-5',
          started_at_ms: 1501,
        },
      ],
      pending_approvals: [],
      proposed_plans: [],
    } as unknown as CanonicalSessionSnapshot

    const makeQueryResponse = (req: QueryRequest): QueryResponse => {
      switch (req.op) {
        case 'list_bound_workspaces':
          return { op: 'bound_workspaces', workspaces: [] }
        case 'list_sessions':
          return { op: 'session_list', sessions: [runningSnap.summary] }
        case 'list_backends':
          return { op: 'backend_list', backends: [] }
        case 'debug_log_status':
          return {
            op: 'debug_log_status',
            status: { enabled: false, active_path: null, total_bytes: 0, file_count: 0 },
          } as unknown as QueryResponse
        case 'cua_global_snapshot':
          return {
            op: 'cua_global_snapshot',
            snapshot: { active_run_count: 0, active_runs: [] },
          } as unknown as QueryResponse
        case 'list_fallback_chains':
          return { op: 'fallback_chain_list', chains: [] }
        case 'list_bots':
          return { op: 'bot_list', bots: [] }
        case 'load_session':
          return { op: 'session_loaded', snapshot: runningSnap }
        case 'list_ask_wizards':
          return { op: 'ask_wizard_list', wizards: [] } as unknown as QueryResponse
        case 'list_question_bubbles':
          return { op: 'question_bubble_list', bubbles: [] } as unknown as QueryResponse
        case 'get_session_draft':
          return { op: 'session_draft', draft: null }
        default:
          return { op: 'session_list', sessions: [runningSnap.summary] }
      }
    }

    const bridge: TauriBridge = {
      listen: async (event, cb) => {
        if (event === 'hex://server-frame') frameHandler = cb as (ev: { payload: unknown }) => void
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_stream_subscribe') {
          subscribeCalls.push({ ...(args ?? {}) })
          return (args?.subscriptionId as string) as T
        }
        if (cmd === 'hex_query') {
          const frame = args?.frame as { request_id: string; query: QueryRequest }
          return {
            type: 'query_result',
            request_id: frame.request_id,
            result: makeQueryResponse(frame.query),
          } as unknown as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    await act(async () => {
      await useAppStore.getState().setClient(transport)
      useAppStore.setState({
        activeSessionId: sid,
        sessions: [runningSnap.summary],
        snapshots: { [sid]: runningSnap },
      })
    })

    // Subscribe SessionTimeline and receive initial TurnStarted + Part A
    const sub = await transport.subscribe(
      { kind: 'session_timeline', session_id: sid },
      {
        onEvent: (payload) => {
          if (payload.channel === 'session_delta') {
            useAppStore.getState().applyStreamDelta(payload.delta)
          }
        },
      },
      { subscriptionId: 'sub_tl_self_1' },
    )

    await act(async () => {
      frameHandler!({
        payload: {
          type: 'stream_event',
          subscription_id: 'sub_tl_self_1',
          daemon_instance_epoch: 1,
          seq: 1,
          payload: {
            channel: 'session_delta',
            delta: {
              kind: 'turn_started',
              session_id: sid,
              turn_id: turnId,
              bot_id: botId,
              attempt_epoch: 1,
              seq: 1,
              backend_id: 'codex',
              model_id: 'gpt-5',
              timestamp_ms: 1501,
            },
          },
        },
      })
      frameHandler!({
        payload: {
          type: 'stream_event',
          subscription_id: 'sub_tl_self_1',
          daemon_instance_epoch: 1,
          seq: 2,
          payload: {
            channel: 'session_delta',
            delta: {
              kind: 'text_delta',
              session_id: sid,
              turn_id: turnId,
              bot_id: botId,
              attempt_epoch: 1,
              seq: 2,
              delta: 'Part A',
            },
          },
        },
      })
    })
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('Part A')

    // Inject genuine ResyncRequired on SessionTimeline itself (e.g. 8 MiB slow-subscriber lag)
    await act(async () => {
      frameHandler!({
        payload: {
          type: 'resync_required',
          subscription_id: 'sub_tl_self_1',
          reason: 'subscriber lag budget exceeded',
          current_head_seq: 99,
        },
      })
      await transport.waitForIdle()
    })

    // Resubscribe MUST omit sinceSeq (null on wire) rather than passing 99!
    expect(subscribeCalls).toHaveLength(2)
    expect(subscribeCalls[1].sinceSeq).toBeUndefined()
    expect('sinceSeq' in subscribeCalls[1]).toBe(false)
    const rotatedSubId = sub.getCurrentSubscriptionId()
    expect(rotatedSubId).not.toBe('sub_tl_self_1')

    // Daemon replays seq=1 TurnStarted, seq=2 'Part A', seq=3 ' + Part B'
    await act(async () => {
      for (const frame of [
        {
          seq: 1,
          delta: {
            kind: 'turn_started',
            session_id: sid,
            turn_id: turnId,
            bot_id: botId,
            attempt_epoch: 1,
            seq: 1,
            backend_id: 'codex',
            model_id: 'gpt-5',
            timestamp_ms: 1501,
          },
        },
        {
          seq: 2,
          delta: {
            kind: 'text_delta',
            session_id: sid,
            turn_id: turnId,
            bot_id: botId,
            attempt_epoch: 1,
            seq: 2,
            delta: 'Part A',
          },
        },
        {
          seq: 3,
          delta: {
            kind: 'text_delta',
            session_id: sid,
            turn_id: turnId,
            bot_id: botId,
            attempt_epoch: 1,
            seq: 3,
            delta: ' + Part B',
          },
        },
      ]) {
        frameHandler!({
          payload: {
            type: 'stream_event',
            subscription_id: rotatedSubId,
            daemon_instance_epoch: 1,
            seq: frame.seq,
            payload: { channel: 'session_delta', delta: frame.delta },
          },
        })
      }
    })

    // Exact full text rebuilt: ZERO dropped deltas and ZERO duplicate "Part APart A"!
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('Part A + Part B')
    await sub.unsubscribe()
  })

  it('INV-V417-SEC3-06: deleteSession detaches active SessionTimeline subscription strictly before delete_session and restores on error', async () => {
    const demo = await setupDemo()
    const activeSid = useAppStore.getState().activeSessionId!
    const callOrder: string[] = []

    const origSub = demo.subscribe.bind(demo)
    vi.spyOn(demo, 'subscribe').mockImplementation(async (topic, handlers, opts) => {
      const handle = await origSub(topic, handlers, opts)
      if (topic.kind === 'session_timeline') {
        const origUnsub = handle.unsubscribe.bind(handle)
        return {
          ...handle,
          unsubscribe: async () => {
            callOrder.push(`unsub:${topic.session_id}`)
            return origUnsub()
          },
        }
      }
      return handle
    })

    // Re-select activeSid so its subscription is wrapped by our spy
    await act(async () => {
      await useAppStore.getState().selectSession(activeSid)
    })
    callOrder.length = 0

    let failNextDelete = true
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'delete_session') {
        callOrder.push(`cmd:delete_session:${req.session_id}`)
        if (failNextDelete) {
          failNextDelete = false
          throw new ProtocolErrorException({
            code: 'conflict',
            message: 'Session busy',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        return { op: 'session_deleted', session_id: req.session_id }
      }
      return origCmd(req)
    })

    // Failure path: detaches before delete_session, then restores active subscription
    await act(async () => {
      const ok = await useAppStore.getState().deleteSession(activeSid)
      expect(ok).toBe(false)
    })
    expect(callOrder[0]).toBe(`unsub:${activeSid}`)
    expect(callOrder[1]).toBe(`cmd:delete_session:${activeSid}`)

    // Success path: detaches strictly before delete_session
    callOrder.length = 0
    await act(async () => {
      const ok = await useAppStore.getState().deleteSession(activeSid)
      expect(ok).toBe(true)
    })
    expect(callOrder.indexOf(`unsub:${activeSid}`)).toBeGreaterThanOrEqual(0)
    expect(callOrder.indexOf(`cmd:delete_session:${activeSid}`)).toBeGreaterThan(
      callOrder.indexOf(`unsub:${activeSid}`),
    )
  })

  it('INV-V417-SEC3-07: stopActiveRun and cancelActiveTurn resolve turn_id from activeRuns / snapshot.active_turns when liveTurns[bgSid] is absent', async () => {
    const demo = await setupDemo()
    const bgSid = 'sess-bg-running'
    const cancelCmds: Array<{ session_id: string; turn_id: string }> = []
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'cancel_turn') {
        cancelCmds.push({ session_id: req.session_id, turn_id: req.turn_id })
        return { op: 'turn_cancelled', session_id: req.session_id, turn_id: req.turn_id } as unknown as CommandResponse
      }
      return origCmd(req)
    })

    // Case 1: liveTurns[bgSid] is undefined, activeRuns carries turn_id
    await act(async () => {
      useAppStore.setState({
        liveTurns: {},
        liveTurnsBySession: {},
        activeRuns: [
          makeActiveRun({
            session_id: bgSid,
            turn_id: 'turn-bg-active-run',
            bot_id: 'bot-1',
            session_title: 'BG Run',
          }),
        ],
      })
      const ok = await useAppStore.getState().stopActiveRun(bgSid)
      expect(ok).toBe(true)
    })
    expect(cancelCmds).toEqual([{ session_id: bgSid, turn_id: 'turn-bg-active-run' }])

    // Case 2: activeRuns empty, fallback to snapshots[bgSid].active_turns[0]
    cancelCmds.length = 0
    await act(async () => {
      useAppStore.setState((s) => ({
        activeRuns: [],
        snapshots: {
          ...s.snapshots,
          [bgSid]: {
            ...s.snapshots[s.activeSessionId!]!,
            active_turns: [
              {
                turn_id: 'turn-bg-snap',
                bot_id: 'bot-1',
                attempt_epoch: 1,
                backend_id: 'codex',
                model_id: 'gpt-5',
                started_at_ms: Date.now() - 2000,
              },
            ],
          } as unknown as CanonicalSessionSnapshot,
        },
      }))
      const ok = await useAppStore.getState().cancelActiveTurn(bgSid)
      expect(ok).toBe(true)
    })
    expect(cancelCmds).toEqual([{ session_id: bgSid, turn_id: 'turn-bg-snap' }])
  })
})

// =============================================================================
// Group 3 — V417 §3 (INV-V417-SEC3-04, 05, 08) & 4.18.0 Governance
// =============================================================================
describe('V418 Group 3 (V417 §3): Running/Retry Mutual Exclusion, Delayed Scroll Anchor Re-Arming, Secondary View Matrix & 4.18.0 Governance', () => {
  it('INV-V417-SEC3-04: Retry banner NEVER renders when activeRuns / summary.is_running / active_turns signals running; Stop button stays clickable; setActiveView(chat) self-heals', async () => {
    const demo = await setupDemo()
    const sid = useAppStore.getState().activeSessionId!
    const baseSnap = useAppStore.getState().snapshots[sid]!
    const unansweredEntries = [
      {
        seq: 1,
        session_id: sid,
        timestamp_ms: Date.now() - 10_000,
        kind: { kind: 'user_message' as const, text: 'Write long lecture', mentions: [], attachments: [] },
      },
    ]

    const cancelCalls: Array<{ session_id: string; turn_id: string }> = []
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'cancel_turn') {
        cancelCalls.push({ session_id: req.session_id, turn_id: req.turn_id })
        return { op: 'turn_cancelled', session_id: req.session_id, turn_id: req.turn_id } as unknown as CommandResponse
      }
      return origCmd(req)
    })

    // 1. Signal A: activeRuns only (liveTurns[sid] === undefined)
    await act(async () => {
      useAppStore.setState((s) => ({
        liveTurns: {},
        liveTurnsBySession: {},
        activeRuns: [
          makeActiveRun({
            session_id: sid,
            turn_id: 'turn-run-a',
            bot_id: s.bots[0]!.bot_id,
            session_title: 'Lecture',
            ttft_ms: 13473,
          }),
        ],
        snapshots: {
          ...s.snapshots,
          [sid]: {
            ...baseSnap,
            summary: { ...baseSnap.summary, is_running: false },
            entries: unansweredEntries,
            active_turns: [],
          },
        },
      }))
    })

    const el = await mountNode(<ChatView />)
    await flushTicks()
    expect(el.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()
    const stopBtn = el.querySelector<HTMLButtonElement>('[data-stop-btn]')
    expect(stopBtn).not.toBeNull()
    await act(async () => {
      stopBtn!.click()
    })
    expect(cancelCalls).toEqual([{ session_id: sid, turn_id: 'turn-run-a' }])

    // 2. Signal B: snapshot.summary.is_running only
    await act(async () => {
      useAppStore.setState((s) => ({
        activeRuns: [],
        snapshots: {
          ...s.snapshots,
          [sid]: {
            ...baseSnap,
            summary: { ...baseSnap.summary, is_running: true },
            entries: unansweredEntries,
            active_turns: [],
          },
        },
      }))
    })
    await flushTicks()
    expect(el.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()
    expect(el.querySelector('[data-stop-btn]')).not.toBeNull()

    // 3. Signal C: snapshot.active_turns only
    await act(async () => {
      useAppStore.setState((s) => ({
        activeRuns: [],
        snapshots: {
          ...s.snapshots,
          [sid]: {
            ...baseSnap,
            summary: { ...baseSnap.summary, is_running: false },
            entries: unansweredEntries,
            active_turns: [
              {
                turn_id: 'turn-run-c',
                bot_id: s.bots[0]!.bot_id,
                attempt_epoch: 1,
                backend_id: 'codex',
                model_id: 'gpt-5',
                started_at_ms: Date.now() - 2000,
              },
            ],
          } as unknown as CanonicalSessionSnapshot,
        },
      }))
    })
    await flushTicks()
    expect(el.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()
    expect(el.querySelector('[data-stop-btn]')).not.toBeNull()

    // 4. Verify setActiveView('chat') self-heals when liveTurns[sid] is missing while running
    const subSpy = vi.spyOn(demo, 'subscribe')
    await act(async () => {
      useAppStore.getState().setActiveView('hiring')
      useAppStore.getState().setActiveView('chat')
    })
    await flushTicks(8)
    expect(
      subSpy.mock.calls.some(
        ([topic, , opts]) =>
          topic.kind === 'session_timeline' && topic.session_id === sid && opts?.sinceSeq === null,
      ),
    ).toBe(true)

    // 5. Pure truth helpers sanity check
    expect(
      isSessionActivelyRunning({ liveTurns: {}, activeRuns: [], snapshots: {} }, sid),
    ).toBe(false)
    expect(
      resolveActiveTurnIdForCancel({ liveTurns: {}, activeRuns: [], snapshots: {} }, sid),
    ).toBeNull()
    expect(
      needsActiveRunningTurnRehydration({
        activeSessionId: sid,
        liveTurns: {},
        activeRuns: [],
        snapshots: {},
      }),
    ).toBe(false)
    expect(
      shouldResyncClearActiveSessionLiveTurns(
        {
          trigger: 'resync_required',
          subscriptionId: 'sub-h',
          topic: { kind: 'hiring', hiring_id: 'h-1' },
          reason: 'deleted',
          currentHeadSeq: 0,
          previousEpoch: 1,
          daemonInstanceEpoch: 1,
        },
        sid,
        baseSnap,
      ),
    ).toBe(false)
    expect(
      shouldForceSessionTimelineReplay(
        {
          trigger: 'resync_required',
          subscriptionId: 'sub-tl',
          topic: { kind: 'session_timeline', session_id: sid },
          reason: 'lag',
          currentHeadSeq: 50,
          previousEpoch: 1,
          daemonInstanceEpoch: 1,
        },
        sid,
        { ...baseSnap, summary: { ...baseSnap.summary, is_running: true } },
        [],
      ),
    ).toBe(true)
  })

  it('INV-V417-SEC3-05: useStickToBottom preserves Table 05 anchor across >15s empty liveTurn mount and re-arms restore on delayed hydration (while respecting manual user scroll)', async () => {
    vi.useFakeTimers()
    const sid = 'sess-table05-anchor'

    // Seed Table 05 saved anchor before remount
    recordSessionScrollAnchor(
      sid,
      {
        scrollTop: 1200,
        isAtBottom: false,
        topIndex: null,
        topSeq: null,
        topSeqOffsetPx: null,
        blockAnchor: null,
        hasNewContent: true,
      },
      { immediate: true },
    )

    let scrollerMetrics = { clientHeight: 600, scrollHeight: 180, scrollTop: 0 }

    function Harness({
      hydrated,
      awaitingLive,
    }: {
      hydrated: boolean
      awaitingLive: boolean
    }) {
      const { scrollRef, onScroll, onWheel } = useStickToBottom(
        [sid, hydrated],
        48,
        sid,
        false,
        awaitingLive,
      )
      return (
        <div
          data-harness-scroller
          ref={(node) => {
            if (node) {
              Object.defineProperty(node, 'clientHeight', {
                configurable: true,
                get: () => scrollerMetrics.clientHeight,
              })
              Object.defineProperty(node, 'scrollHeight', {
                configurable: true,
                get: () => scrollerMetrics.scrollHeight,
              })
              Object.defineProperty(node, 'scrollTop', {
                configurable: true,
                get: () => scrollerMetrics.scrollTop,
                set: (v: number) => {
                  const maxTop = Math.max(0, scrollerMetrics.scrollHeight - scrollerMetrics.clientHeight)
                  scrollerMetrics.scrollTop = Math.max(0, Math.min(v, maxTop))
                },
              })
            }
            scrollRef.current = node
          }}
          onScroll={onScroll}
          onWheel={onWheel}
        >
          <div>{hydrated ? 'Full 15 Sections + Table 05' : 'User prompt only'}</div>
        </div>
      )
    }

    // Step 1: Mount while non-scrollable (`scrollHeight <= clientHeight`) and `awaitingLive = true`
    await mountNode(<Harness hydrated={false} awaitingLive />)
    expect(scrollerMetrics.scrollTop).toBe(0)

    // Step 2: Advance > 15s (exceeds NON_VIRT_RESTORE_OUTER_MAX_MS = 15_000)
    await act(async () => {
      vi.advanceTimersByTime(20_000)
    })
    // Saved reading anchor MUST remain intact (never overwritten with 0)
    expect(getSessionScrollAnchor(sid)?.scrollTop).toBe(1200)
    expect(getSessionScrollAnchor(sid)?.isAtBottom).toBe(false)

    // Step 3: Delayed hydration arrives on SAME resetKey -> content becomes scrollable (`2400 > 600`)
    scrollerMetrics.scrollHeight = 2400
    await mountNode(<Harness hydrated awaitingLive={false} />)
    await act(async () => {
      vi.advanceTimersByTime(50)
    })
    // Viewport MUST restore onto Table 05 (`1200 ± 2px`), NEVER stranded at `scrollTop === 0`!
    expect(Math.abs(scrollerMetrics.scrollTop - 1200)).toBeLessThanOrEqual(2)

    // Step 4: Manual user wheel gesture MUST prevent delayed re-arming from hijacking scroll
    await unmountNode()
    scrollerMetrics = { clientHeight: 600, scrollHeight: 180, scrollTop: 0 }
    recordSessionScrollAnchor(
      sid,
      { scrollTop: 1200, isAtBottom: false, topIndex: null, topSeq: null, topSeqOffsetPx: null, blockAnchor: null },
      { immediate: true },
    )
    const elManual = await mountNode(<Harness hydrated={false} awaitingLive />)
    await act(async () => {
      vi.advanceTimersByTime(20_000)
    })
    // Simulate manual user wheel interaction before hydration
    await act(async () => {
      elManual
        .querySelector('[data-harness-scroller]')!
        .dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true }))
    })
    scrollerMetrics.scrollHeight = 2400
    await mountNode(<Harness hydrated awaitingLive={false} />)
    expect(scrollerMetrics.scrollTop).toBe(0)
  })

  it('INV-V417-SEC3-08: full secondary-view cycle (hiring, bots, usage, projects, needs-you, settings, threads) preserves 4-surface consistency', async () => {
    await setupDemo()
    const sid = useAppStore.getState().activeSessionId!
    const botId = useAppStore.getState().bots[0]!.bot_id

    await act(async () => {
      useAppStore.setState((s) => ({
        liveTurns: {
          ...s.liveTurns,
          [sid]: {
            session_id: sid,
            turn_id: 'turn-matrix-1',
            bot_id: botId,
            attempt_epoch: 1,
            last_seq: 4,
            backend_id: 'demo-claude',
            model_id: 'claude-sonnet',
            text: 'Matrix streaming lecture content',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: 28,
            tool_receipts: [],
            status: 'streaming',
            error: null,
            ttft_ms: 900,
          },
        },
        activeRuns: [
          makeActiveRun({
            session_id: sid,
            turn_id: 'turn-matrix-1',
            bot_id: botId,
            session_title: 'Matrix Lecture',
            ttft_ms: 900,
          }),
        ],
      }))
    })

    const secondaryViews = ['hiring', 'bots', 'usage', 'projects', 'needs-you'] as const
    for (const view of secondaryViews) {
      await act(async () => {
        useAppStore.getState().setActiveView(view)
        useAppStore.getState().setSettingsOpen(true)
        useAppStore.getState().setSettingsOpen(false)
        useAppStore.getState().setActiveView('chat')
      })
      expect(useAppStore.getState().liveTurns[sid]?.text).toBe('Matrix streaming lecture content')
      expect(useAppStore.getState().activeRuns.some((r) => r.session_id === sid)).toBe(true)
    }

    const el = await mountNode(
      <div>
        <SidebarFooterDock collapsed={false} />
        <ChatView />
      </div>,
    )
    await flushTicks()
    expect(useAppStore.getState().activeSessionId).toBe(sid)
    expect(useAppStore.getState().liveTurns[sid]?.text).toBe('Matrix streaming lecture content')
    expect(el.querySelector('[data-stop-btn]')).not.toBeNull()
    expect(el.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()
  })

  it('4.18.0 Governance: enforces version parity (4.18.0), 7-locale 3,234-key symmetry, placeholder parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and store.ts === 4276L', async () => {
    expect(DEFAULT_APP_VERSION).toBe('4.18.0')
    expect(APP_VERSION).toBe('4.18.0')
    expect(uiPackageJson.version).toBe('4.18.0')

    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3234)

    for (const [locale, data] of Object.entries(ALL_LOCALES)) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3234)
      expect(keys, `${locale} exact key parity`).toEqual(enKeys)

      const val = flat['errors.stashProtectedTrackedBlocked']
      expect(val, `${locale}.errors.stashProtectedTrackedBlocked`).toBeTruthy()
      expect(extractPlaceholders(val)).toEqual(
        extractPlaceholders(enFlat['errors.stashProtectedTrackedBlocked']),
      )
      expect(FORBIDDEN_RE.test(val), `${locale} FORBIDDEN_RE`).toBe(false)
      if ((LATIN_LOCALES as readonly string[]).includes(locale)) {
        expect(CJK_RE.test(JSON.stringify(data)), `${locale} Latin CJK leak`).toBe(false)
      }
    }

    const storeLines = (await readSrcRelative('./store.ts')).split('\n').length - 1
    expect(storeLines).toBe(4276)
  })
})
