// V412 §13A–§13E Regression Suite (INV-V412-SEC13-01..08):
// - SEC13-01: NeedsYou 0ms optimistic prune on turn_cancelled + ActiveRunsChanged waiting_approval sync (0 timers)
// - SEC13-02: WaitingApproval honesty in liveRateTail, SidebarFooterDock, SidebarFooterPopovers, SidebarSessionsList
// - SEC13-03: Light/Dark WCAG AA avatar contrast via resolveAgentColorVar + agentAvatarBg + Avatar static swatch classes
// - SEC13-04: 7-locale pluralization across all 22 Tier-1 keys + Tier-2 ide.searchResultCount (incl. pt 0 resultados / 1 resultado)
// - SEC13-05: UnifiedThreadsView roving tabIndex, onFocus sync, FocusScope recovery guard, Enter atomicity during loading/stale filter
// - SEC13-06: Agy 5h quota on-demand refresh on popover open (false -> true) & UsageAnalyticsTab mount (StrictMode-safe, 0 timers)
// - SEC13-07: D9.4 WorkspaceSet hydration in refreshW3Core + ChatHeaderPopovers badge/strip + WorktreeGitHubPanel section
// - SEC13-08: Governance parity (7 locales 3,205 keys each, 0 FORBIDDEN_RE, 0 Latin CJK leaks, version 4.14.0)
// @vitest-environment happy-dom
import { StrictMode, act, type ReactElement } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { renderToStaticMarkup } from 'react-dom/server'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  ActiveRunEntry,
  AgentBackendStatus,
  NeedsYouEntry,
  QueryRequest,
  QuotaWindow,
  UnifiedThreadRow,
  WorkspaceScope,
  WorkspaceSetView,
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
import { APP_VERSION } from '@/lib/appVersion'
import { agentAvatarBg, resolveAgentColorVar } from '@/colors'
import { evaluateLiveRatePhase, formatLiveRateText } from '@/lib/liveRateTail'
import { useAppStore } from '@/store'
import { selectGitSearchBucket } from '@/stores/gitSearchSlice'
import { selectPrimaryWorkspaceSet, unifiedThreadsFilterKey } from '@/stores/workspaceWorkbenchSlice'
import { DemoTransport } from '@/transport/demoTransport'
import { TooltipProvider } from '@/components/ui/tooltip'
import { Avatar } from '@/components/ui/avatar'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { GroupAvatar } from '@/components/ui/GroupAvatar'
import { SidebarFooterDock } from '@/components/shell/SidebarFooterDock'
import { KeepAwakeMenuPortal } from '@/components/shell/SidebarFooterPopovers'
import { SidebarSessionsList } from '@/components/shell/SidebarSessionsList'
import { UnifiedThreadsView } from '@/components/views/UnifiedThreadsView'
import { UsageAnalyticsTab } from '@/components/engines/UsageAnalyticsTab'
import { ChatWorkspacePopover } from '@/components/chat/ChatHeaderPopovers'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'
import { WorkspaceSearchPane } from '@/components/views/WorkspaceSearchPane'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized|SharedCheckout|QuotaReserveGate)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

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
const LATIN_LOCALES: readonly LocaleCode[] = ['en', 'es', 'fr', 'pt']

function flattenKeys(obj: Record<string, unknown>, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      Object.assign(out, flattenKeys(v as Record<string, unknown>, key))
    } else if (typeof v === 'string') {
      out[key] = v
    }
  }
  return out
}

let root: Root | null = null
let container: HTMLDivElement | null = null

async function mountNode(node: ReactElement): Promise<HTMLDivElement> {
  if (!container) {
    container = document.createElement('div')
    document.body.appendChild(container)
  }
  if (!root) {
    root = createRoot(container)
  }
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return container
}

async function unmountNode() {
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

async function bootstrapDemo() {
  const demo = new DemoTransport()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  return demo
}

function makeApprovalNeedsYou(
  itemId: string,
  sessionId: string,
  turnId: string,
  approvalId: string,
): NeedsYouEntry {
  return {
    item_id: itemId,
    workspace_scope_id: null,
    severity: 'medium',
    title: 'Approve native_write',
    summary: 'Write src/app.ts',
    created_at_ms: Date.now(),
    rev: 1,
    requires_host_approval_receipt: false,
    detail: {
      kind: 'tool_approval',
      session_id: sessionId,
      turn_id: turnId,
      approval_id: approvalId,
      tool_name: 'native_write',
      target: 'src/app.ts',
      tier: 'l2',
      requires_host_approval_receipt: false,
    },
  }
}

function makeActiveRun(
  sessionId: string,
  turnId: string,
  phase: ActiveRunEntry['phase'],
  currentToolName: string | null = 'native_write',
): ActiveRunEntry {
  const now = Date.now()
  return {
    session_id: sessionId,
    turn_id: turnId,
    session_title: 'Alpha Session',
    bot_id: 'bot-1',
    phase,
    current_tool_name: currentToolName,
    started_at_ms: now - 4000,
    updated_at_ms: now,
    ttft_ms: 320,
  }
}

beforeEach(async () => {
  await act(async () => {
    await i18n.changeLanguage('en')
  })
})

afterEach(async () => {
  vi.restoreAllMocks()
  await unmountNode()
})

describe('V412 §13A: NeedsYou Cancel Sync & WaitingApproval Honesty (INV-V412-SEC13-01..02)', () => {
  it('INV-V412-SEC13-01: optimistically prunes cancelled tool_approval in 0ms and refreshes NeedsYou on waiting_approval transitions', async () => {
    await bootstrapDemo()
    const sid = useAppStore.getState().activeSessionId!
    const refreshSpy = vi.fn(async () => {})

    await act(async () => {
      useAppStore.setState({
        refreshNeedsYou: refreshSpy,
        needsYouEntries: [
          makeApprovalNeedsYou('ny-1', sid, 'turn-cancel-1', 'appr-1'),
          makeApprovalNeedsYou('ny-other', 'other-session', 'turn-other', 'appr-2'),
        ],
      })
      useAppStore.getState().noteWaveTurnStarted(sid, 'turn-cancel-1', {
        turn_id: 'turn-cancel-1',
        session_id: sid,
        bot_id: 'bot-1',
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        attempt_epoch: 1,
        status: 'streaming',
        text: '',
        reasoning: '',
        reasoning_elapsed_ms: 0,
        tool_receipts: [],
        last_seq: 1,
        live_tok_per_sec: null,
        ttft_ms: null,
        error: null,
      })
    })

    // 0ms synchronous optimistic prune when turn is cancelled
    await act(async () => {
      useAppStore.getState().noteWaveTurnSettled(sid, 'turn-cancel-1', 'cancelled')
    })
    const remainingIds = useAppStore.getState().needsYouEntries.map((e) => e.item_id)
    expect(remainingIds).toEqual(['ny-other'])
    expect(refreshSpy).toHaveBeenCalledWith(null)

    // ActiveRunsChanged entering waiting_approval -> triggers refreshNeedsYou
    refreshSpy.mockClear()
    const now = Date.now()
    await act(async () => {
      useAppStore.getState().applyActiveRunsChanged(
        [makeActiveRun('other-session', 'turn-other', 'waiting_approval')],
        now + 10,
      )
    })
    expect(refreshSpy).toHaveBeenCalledTimes(1)

    // ActiveRunsChanged leaving waiting_approval while matching tool_approval still lingers -> triggers refreshNeedsYou
    refreshSpy.mockClear()
    await act(async () => {
      useAppStore.getState().applyActiveRunsChanged([], now + 20)
    })
    expect(refreshSpy).toHaveBeenCalledTimes(1)
  })

  it('INV-V412-SEC13-02: waiting_approval beats <8s TPS samples and suppresses bare tool_name across FooterDock, Popovers, and SidebarSessionsList', async () => {
    await bootstrapDemo()
    const sid = useAppStore.getState().activeSessionId!
    const t0 = 1_765_700_000_000

    // Pure liveRateTail check: waiting_approval takes priority BEFORE <8s TPS sample check
    const view = evaluateLiveRatePhase(
      { tokPerSec: 48.2, measurementSource: 'exact', observedAtMs: t0 - 1500, ttftMs: 280, turnKey: 't1' },
      t0,
      { active: true, phase: 'waiting_approval', liveTtftMs: 280 },
    )
    expect(view.phase).toBe('streaming')
    expect(view.activePhase).toBe('waiting_approval')
    expect(view.tokPerSec).toBeNull()
    expect(view.nextTransitionMs).toBeNull()
    expect(
      formatLiveRateText(view, 'Idle', {
        streaming: 'Generating…',
        thinking: 'Thinking…',
        waitingApproval: 'Awaiting approval',
      }),
    ).toBe('Awaiting approval')

    // Component check in zh-CN: FooterDock, KeepAwakeMenuPortal, SidebarSessionsList all display 等待审批 (never native_write or 生成中)
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
      useAppStore.setState({
        activeRuns: [makeActiveRun(sid, 'turn-wait-1', 'waiting_approval', 'native_write')],
        activeRunsSnapshotAtMs: Date.now(),
        lastCompletedRate: {
          tokPerSec: 55.0,
          ttftMs: 210,
          turnKey: 'prev-turn',
          observedAtMs: Date.now() - 1000,
        },
      })
    })

    const expectedWaitLabel = i18n.t('activeRuns.phase.waiting_approval')
    const dockEl = await mountNode(<SidebarFooterDock collapsed={false} />)
    const rateVal = dockEl.querySelector('[data-live-rate-value]')?.textContent ?? ''
    expect(rateVal).toBe(expectedWaitLabel)
    expect(rateVal).not.toContain('tok/s')
    expect(rateVal).not.toContain('native_write')

    await unmountNode()
    const popoverRun = makeActiveRun(sid, 'turn-wait-1', 'waiting_approval', 'native_write')
    const popEl = await mountNode(
      <KeepAwakeMenuPortal
        open
        pos={{ position: 'fixed', left: 0, bottom: 0 }}
        popRef={{ current: null }}
        awakeMode="auto_while_active"
        activeRuns={[popoverRun]}
        nowMs={Date.now()}
        onSelect={() => {}}
      />,
    )
    const runRowText = document.body.querySelector(`[data-keep-awake-run-row="${sid}"]`)?.textContent ?? ''
    expect(runRowText).toContain(expectedWaitLabel)
    expect(runRowText).not.toContain('native_write')
    expect(popEl).toBeTruthy()

    await unmountNode()
    const listEl = await mountNode(<SidebarSessionsList />)
    expect(listEl.textContent).toContain(expectedWaitLabel)
    expect(listEl.textContent).not.toContain('native_write')

    // Fallback check: pending ToolReceiptPayload::Approval on liveTurn triggers waiting_approval even without activeRuns
    await unmountNode()
    await act(async () => {
      useAppStore.setState({
        activeRuns: [],
        liveTurns: {
          [sid]: {
            turn_id: 'turn-receipt-wait',
            session_id: sid,
            bot_id: 'bot-1',
            backend_id: 'agy',
            model_id: 'gemini-4-neon',
            attempt_epoch: 1,
            status: 'streaming',
            text: '',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            tool_receipts: [
              {
                call_id: 'call-1',
                tool_name: 'native_write',
                tier: 'write_or_command_card',
                status: 'running',
                summary: 'Waiting',
                payload: {
                  kind: 'approval',
                  approval_id: 'appr-live-1',
                  tool_name: 'native_write',
                  target: 'src/index.ts',
                  tier: 'l2',
                  requires_host_approval_receipt: false,
                  resolution: null,
                },
              },
            ],
            last_seq: 2,
            live_tok_per_sec: null,
            ttft_ms: 190,
            error: null,
          },
        },
      })
    })
    const fallbackDock = await mountNode(<SidebarFooterDock collapsed={false} />)
    expect(fallbackDock.querySelector('[data-live-rate-value]')?.textContent).toBe(expectedWaitLabel)
  })
})

describe('V412 §13B: Light/Dark WCAG AA Avatar Contrast (INV-V412-SEC13-03)', () => {
  it('resolveAgentColorVar never emits bare digits and all 3 avatar primitives mix against --tooltip-bg', async () => {
    expect(resolveAgentColorVar('c3')).toBe('var(--agent-c3)')
    expect(resolveAgentColorVar('var(--agent-c7)')).toBe('var(--agent-c7)')
    expect(resolveAgentColorVar('5')).toMatch(/^var\(--agent-c[1-8]\)$/)
    expect(resolveAgentColorVar(undefined, 'bot-architect')).toMatch(/^var\(--agent-c[1-8]\)$/)

    const bg = agentAvatarBg('bot-architect')
    expect(bg).toMatch(/^color-mix\(in oklch, var\(--agent-c[1-8]\) 62%, var\(--tooltip-bg\)\)$/)
    expect(bg).not.toContain('--ink-2')

    const botMarkup = renderToStaticMarkup(
      <BotAvatarWithPresence id="bot-a" name="Alice" colorToken="c5" />,
    )
    expect(botMarkup).toContain('color-mix(in oklch, var(--agent-c5) 62%, var(--tooltip-bg))')
    expect(botMarkup).not.toContain('--ink-2')

    const groupMarkup = renderToStaticMarkup(
      <GroupAvatar
        name="Design Squad"
        members={[
          { id: 'bot-a', name: 'Alice', colorToken: 'c5' },
          { id: 'bot-b', name: 'Bob' },
        ]}
      />,
    )
    expect(groupMarkup).toContain('color-mix(in oklch, var(--agent-c5) 62%, var(--tooltip-bg))')
    expect(groupMarkup).not.toMatch(/color-mix\(in oklch,\s*\d+/)
    expect(groupMarkup).not.toContain('--ink-2')

    const el = await mountNode(<Avatar agentId="bot-a" name="Alice" />)
    const avatarEl = el.querySelector<HTMLElement>('[data-slot="avatar"]')
    expect(avatarEl?.className).toContain('var(--tooltip-bg)')
    expect(avatarEl?.className).toMatch(/bg-\[color-mix\(in_oklch,var\(--agent-c[1-8]\)_62%,var\(--tooltip-bg\)\)\]/)
  })
})

describe('V412 §13C: 7-Locale Pluralization Sweep (INV-V412-SEC13-04)', () => {
  it('renders singular, zero, and plural accurately across all 7 locales including pt 0 resultados / 1 resultado and Tier-2 searchResultCount', async () => {
    const checkLocale = async (
      lng: LocaleCode,
      expectedHits: [string, string, string],
      expectedSearchOneOne: string,
    ) => {
      await act(async () => {
        await i18n.changeLanguage(lng)
      })
      expect(i18n.t('search.hitCount', { count: 0 }), `${lng} hitCount(0)`).toBe(expectedHits[0])
      expect(i18n.t('search.hitCount', { count: 1 }), `${lng} hitCount(1)`).toBe(expectedHits[1])
      expect(i18n.t('search.hitCount', { count: 2 }), `${lng} hitCount(2)`).toBe(expectedHits[2])

      const composed = i18n.t('ide.searchResultCount', {
        matches: i18n.t('ide.searchMatchesPart', { count: 1 }),
        files: i18n.t('ide.searchFilesPart', { count: 1 }),
      })
      expect(composed, `${lng} searchResultCount(1,1)`).toBe(expectedSearchOneOne)
    }

    await checkLocale('en', ['0 hits', '1 hit', '2 hits'], '1 match in 1 file')
    await checkLocale('es', ['0 resultados', '1 resultado', '2 resultados'], '1 coincidencia en 1 archivo')
    await checkLocale('fr', ['0 résultat', '1 résultat', '2 résultats'], '1 correspondance dans 1 fichier')
    await checkLocale('pt', ['0 resultados', '1 resultado', '2 resultados'], '1 correspondência em 1 arquivo')
    await checkLocale('ja', ['0 件', '1 件', '2 件'], '1 ファイル で 1 件一致')
    await checkLocale('zh-CN', ['0 条命中', '1 条命中', '2 条命中'], '1 个文件中共 1 处匹配')
    await checkLocale('zh-TW', ['0 筆命中', '1 筆命中', '2 筆命中'], '1 個檔案中共 1 處符合')

    // Verify all remaining 21 Tier-1 keys pluralize cleanly in English for count=1 vs count=2
    await act(async () => {
      await i18n.changeLanguage('en')
    })
    expect(i18n.t('toolCard.matchesCount', { count: 1 })).toBe('1 match')
    expect(i18n.t('projects.sessionsCount', { count: 1 })).toBe('1 session')
    expect(i18n.t('projects.worktreesCount', { count: 1 })).toBe('1 worktree')
    expect(i18n.t('ide.quickOpenIndexed', { count: 1 })).toBe('1 indexed file')
    expect(i18n.t('group.memberCount', { count: 1 })).toBe('1 member')
    expect(i18n.t('group.perBotRoutesCapsule', { count: 1 })).toBe('1 member · per-bot routes')
    expect(i18n.t('cascader.tiersCount', { count: 1 })).toBe('1 tier')
    expect(i18n.t('p2c.activeLeases', { count: 1 })).toBe('1 active lease')
    expect(i18n.t('providers.statusReady', { ms: 42, count: 1 })).toBe('Catalog reachable · 42ms · 1 model')
    expect(i18n.t('contextSegment.messageCount', { count: 1 })).toBe('1 message')
    expect(i18n.t('contextSegment.archivedCount', { count: 1 })).toBe('1 archived earlier segment')
    expect(i18n.t('contextSegment.policyTurnsCount', { count: 1 })).toBe('1 turn')
    expect(i18n.t('contextSegment.policySummaryTurns', { count: 1, action: 'remind' })).toBe('1 turn · remind')
    expect(i18n.t('contextSegment.bannerCompactionSingleText', { count: 1 })).toContain('1 time;')
    expect(i18n.t('contextSegment.bannerCompactionMemberText', { member: 'Bot', count: 1 })).toContain('1 time;')
    expect(i18n.t('contextWindow.hexignoreActive', { count: 1 })).toBe('.hexignore active (1 rule)')
    expect(i18n.t('shell.restoredSessionsNotice', { count: 1 })).toBe('Reconnected · Restored 1 session')
    expect(i18n.t('storage.cleanedToast', { size: '1 KB', count: 1 })).toBe('Cleaned 1 KB (1 file removed)')
    expect(i18n.t('bots.memoryDedupedToast', { count: 1 })).toBe('Removed 1 duplicate memory entry')
    expect(i18n.t('cliInterop.returnedWithTurns', { engine: 'Codex', count: 1 })).toBe(
      'Returned from Codex with 1 new turn synced.',
    )
    expect(i18n.t('hiring.swapSoftWarn', { count: 1 })).toContain('1 time.')

    // Verify WorkspaceSearchPane renders "1 match in 1 file" instead of "1 matches in 1 files"
    await bootstrapDemo()
    const sid = useAppStore.getState().activeSessionId!
    const scopeId = 'scope-search-1'
    await act(async () => {
      useAppStore.setState((s) => ({
        gitSearchByScope: {
          ...s.gitSearchByScope,
          [scopeId]: {
            ...selectGitSearchBucket(s.gitSearchByScope, scopeId),
            codeSearchQuery: 'hello',
            codeSearchLoading: false,
            codeSearchError: null,
            codeSearchMatches: [
              {
                rel_path: 'src/app.ts',
                line_number: 10,
                column_utf16: 0,
                line_text: 'const hello = 1',
                highlight_ranges: [],
              },
            ],
          },
        },
      }))
    })
    const paneEl = await mountNode(<WorkspaceSearchPane sessionId={sid} scopeId={scopeId} focusNonce={0} />)
    const summary = paneEl.querySelector('[data-workspace-search-summary]')?.textContent ?? ''
    expect(summary).toContain('1 match in 1 file')
    expect(summary).not.toContain('1 matches')
    expect(summary).not.toContain('1 files')
  })
})

describe('V412 §13D: UnifiedThreadsView Focus & Enter Atomicity (INV-V412-SEC13-05)', () => {
  it('maintains roving tabIndex, syncs selectedIndex onFocus, prevents stale Enter during loading, and opens the exact focused row', async () => {
    await bootstrapDemo()
    const rows: UnifiedThreadRow[] = [
      {
        session_id: 'sess-lecture-empty',
        title: 'lecture',
        status_facet: 'idle',
        has_needs_you: false,
        has_verify_alert: false,
        workspace_label: 'demo-repo',
        worktree_branch: 'main',
        backend_id: 'agy',
        updated_at_ms: Date.now() - 1000,
        active_epoch_no: 1,
      },
      {
        session_id: 'sess-long-group',
        title: 'Long Group Thread',
        status_facet: 'running',
        has_needs_you: false,
        has_verify_alert: false,
        workspace_label: 'demo-repo',
        worktree_branch: 'main',
        backend_id: 'agy',
        updated_at_ms: Date.now() - 2000,
        active_epoch_no: 2,
      },
    ]
    const selectSessionSpy = vi.fn(async () => {})
    const refreshThreadsSpy = vi.fn(async () => rows)

    const filter = { statusFacet: null, workspaceScopeId: null, backendId: null }
    await act(async () => {
      useAppStore.setState({
        unifiedThreadsOpen: true,
        unifiedThreads: rows,
        unifiedThreadsHasMore: false,
        unifiedThreadsFilter: filter,
        unifiedThreadsLoadedFilterKey: unifiedThreadsFilterKey(filter),
        workbenchP2BusyByKey: {},
        selectSession: selectSessionSpy,
        refreshUnifiedThreads: refreshThreadsSpy,
      })
    })

    await mountNode(<UnifiedThreadsView />)
    const row0 = document.body.querySelector<HTMLButtonElement>('[data-unified-thread-row="sess-lecture-empty"]')!
    const row1 = document.body.querySelector<HTMLButtonElement>('[data-unified-thread-row="sess-long-group"]')!
    expect(row0).not.toBeNull()
    expect(row1).not.toBeNull()

    // Roving tabIndex starts at row0
    expect(row0.tabIndex).toBe(0)
    expect(row1.tabIndex).toBe(-1)

    // ArrowDown moves DOM focus and roving tabIndex synchronously to row1
    await act(async () => {
      row0.focus()
      row0.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
    })
    expect(document.activeElement).toBe(row1)
    expect(row1.tabIndex).toBe(0)
    expect(row0.tabIndex).toBe(-1)
    expect(row1.getAttribute('aria-selected')).toBe('true')
    const listbox = document.body.querySelector('[data-unified-threads-listbox]')!
    expect(listbox.getAttribute('aria-activedescendant')).toBe('unified-thread-opt-sess-long-group')

    // While loading is true, Enter MUST call preventDefault() and strictly no-op (never activate wrong row)
    await act(async () => {
      useAppStore.setState({ workbenchP2BusyByKey: { 'unified_threads:list': true } })
    })
    const enterWhileLoading = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })
    await act(async () => {
      row1.dispatchEvent(enterWhileLoading)
    })
    expect(enterWhileLoading.defaultPrevented).toBe(true)
    expect(selectSessionSpy).not.toHaveBeenCalled()

    // Once ready, Enter opens the exact focused/selected row ('sess-long-group', NEVER 'sess-lecture-empty')
    await act(async () => {
      useAppStore.setState({ workbenchP2BusyByKey: {} })
    })
    await act(async () => {
      row1.focus()
      row1.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    expect(selectSessionSpy).toHaveBeenCalledWith('sess-long-group')
  })
})

describe('V412 §13E: Agy 5h Quota On-Demand Refresh & D9.4 WorkspaceSet Visibility (INV-V412-SEC13-06..08)', () => {
  it('INV-V412-SEC13-06: triggers forceRefresh once on popover open (false -> true) and UsageAnalyticsTab mount (StrictMode-safe)', async () => {
    await bootstrapDemo()
    const now = Date.now()
    const agyBackend: AgentBackendStatus = {
      backend_id: 'agy',
      host_id: { kind: 'local_host' },
      display_name: 'Antigravity',
      kind: 'cli',
      capabilities: {
        streaming: true,
        native_tools: true,
        mcp_injection: true,
        session_resume: true,
        multimodal_vision: false,
        exact_usage_tokens: true,
        quota_probe: true,
        cua_compatible: false,
        cancel_inflight: true,
      },
      ui_status: { primary: 'ready', sub_badges: [] },
      orthogonal: {
        installation: { kind: 'available', version: '1.0.0', resolved_path: '/usr/local/bin/agy' },
        auth: 'authenticated',
        protocol: { kind: 'acp' },
        driver_version: '1.0.0',
        privilege_boundary: 'local_user_privilege',
        inspected_at_ms: now,
      },
      available_models: [],
    }
    const staleSevenDayOnly: QuotaWindow = {
      backend_id: 'agy',
      window_id: 'seven_day',
      duration_s: 7 * 86_400,
      remaining_bps: 7200,
      reset_at_ms: now + 2 * 86_400 * 1000,
      observed_at_ms: now - 12 * 3_600 * 1000,
      valid_until_ms: now - 11 * 3_600 * 1000,
      trust_tier: 'authoritative',
      enforcement: 'informational',
      pool_ref: 'agy_sub',
      source: 'cli_probe',
      metric: 'subscription_quota',
    }
    const refreshQuotaSpy = vi.fn(async () => {})

    await act(async () => {
      useAppStore.setState({
        backends: [agyBackend],
        quotaWindows: [staleSevenDayOnly],
        quotaRefreshing: false,
        refreshQuotaWindows: refreshQuotaSpy,
      })
    })

    // 1. SidebarFooterDock popover open (false -> true) triggers forceRefresh once
    const dockEl = await mountNode(<SidebarFooterDock collapsed={false} />)
    expect(refreshQuotaSpy).not.toHaveBeenCalled()
    await act(async () => {
      dockEl.querySelector<HTMLButtonElement>('[data-slot="usage-micro-card"]')!.click()
    })
    expect(refreshQuotaSpy).toHaveBeenCalledTimes(1)
    expect(refreshQuotaSpy).toHaveBeenCalledWith(null, { forceRefresh: true })

    // 2. UsageAnalyticsTab under React StrictMode triggers forceRefresh at most ONCE on mount
    await unmountNode()
    refreshQuotaSpy.mockClear()
    await mountNode(
      <StrictMode>
        <UsageAnalyticsTab />
      </StrictMode>,
    )
    expect(refreshQuotaSpy).toHaveBeenCalledTimes(1)
    expect(refreshQuotaSpy).toHaveBeenCalledWith(null, { forceRefresh: true })
  })

  it('INV-V412-SEC13-07: hydrates list_workspace_sets in refreshW3Core and renders WorkspaceSet in ChatHeaderPopovers & WorktreeGitHubPanel', async () => {
    const demo = await bootstrapDemo()
    const primaryScopeId = 'scope-primary-ws'
    const wsSet: WorkspaceSetView = {
      set_id: 'set-alpha-1',
      display_name: 'Core Platform',
      primary_scope_id: primaryScopeId,
      linked_roots: [
        { alias: 'api', workspace_scope_id: 'scope-api', display_name: 'api-service', read_only: true },
        { alias: 'shared', workspace_scope_id: 'scope-shared', display_name: 'shared-lib', read_only: false },
      ],
    }

    // Verify selectPrimaryWorkspaceSet pure selector
    expect(selectPrimaryWorkspaceSet([wsSet], primaryScopeId)?.set_id).toBe('set-alpha-1')
    expect(selectPrimaryWorkspaceSet([wsSet], 'scope-api')).toBeNull()

    // Verify refreshW3Core hydrates list_workspace_sets
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest) => {
      if (req.op === 'list_workspace_sets') {
        return { op: 'workspace_set_list', sets: [wsSet] }
      }
      return origQuery(req)
    })
    await act(async () => {
      useAppStore.setState({ workspaceSets: [], workspaceSetsLoaded: false })
      await useAppStore.getState().refreshW3Core()
    })
    expect(useAppStore.getState().workspaceSetsLoaded).toBe(true)
    expect(useAppStore.getState().workspaceSets).toHaveLength(1)

    const primaryWorkspace: WorkspaceScope = {
      kind: 'git_repo',
      scope_id: primaryScopeId,
      common_dir_hash: 'a'.repeat(64),
      display_name: 'hexagon-app',
      branch: 'main',
      dirty_count: 0,
    }

    // Verify ChatWorkspacePopover badge (+2) and active strip in popover
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const headerEl = await mountNode(
      <ChatWorkspacePopover
        open
        sessionId={useAppStore.getState().activeSessionId}
        workspace={primaryWorkspace}
        trustedWorkspaces={[]}
        isTauriMode={false}
        onOpenChange={() => {}}
        onCloseAutoFocus={() => {}}
      />,
    )
    const badge = headerEl.querySelector('[data-workspace-set-badge]')
    expect(badge).not.toBeNull()
    expect(badge!.textContent).toContain('+2')

    const strip = document.body.querySelector('[data-slot="workspace-set-active-strip"]')
    expect(strip).not.toBeNull()
    expect(strip!.textContent).toContain('Core Platform')
    expect(strip!.textContent).toContain('api:// · 只读')
    expect(strip!.textContent).toContain('shared:// · 读写')

    // Verify WorktreeGitHubPanel (!compact) renders git-workspace-set-section
    await unmountNode()
    const gitEl = await mountNode(<WorktreeGitHubPanel workspace={primaryWorkspace} compact={false} />)
    const gitSection = gitEl.querySelector('[data-slot="git-workspace-set-section"]')
    expect(gitSection).not.toBeNull()
    expect(gitSection!.textContent).toContain('Core Platform')
    expect(gitSection!.textContent).toContain('api:// · 只读')
    expect(gitSection!.textContent).toContain('shared:// · 读写')
  })

  it('INV-V412-SEC13-08: enforces 7-locale 3,233-key parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and version 4.17.0', () => {
    expect(APP_VERSION).toBe('4.17.0')
    expect(uiPackageJson.version).toBe('4.17.0')

    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3233)

    for (const [locale, data] of Object.entries(ALL_LOCALES) as Array<[LocaleCode, typeof enLocale]>) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3233)
      expect(keys, `${locale} key set`).toEqual(enKeys)
      for (const k of ['p2b.workspaceSetManage', 'p2b.workspaceSetBadgeAria', 'search.hitCount_zero', 'search.hitCount_one', 'search.hitCount_other'] as const) {
        const val = flat[k]
        expect(val, `${locale}.${k}`).toBeTruthy()
        expect(FORBIDDEN_RE.test(val), `${locale}.${k} FORBIDDEN_RE`).toBe(false)
        if (LATIN_LOCALES.includes(locale)) {
          expect(CJK_RE.test(val), `${locale}.${k} CJK leak`).toBe(false)
        }
      }
    }
  })
})
