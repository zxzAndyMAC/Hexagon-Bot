// V410-UI-FINAL (§10 Tail 2 Cure) Regression Suite:
// - INV-V49-SEC10-01: RESTART_NOTICE and all `code: None` historical English SystemNotices render localized across 7 locales with 0 leak, 0 snapshot mutation, and retry bar intact.
// - INV-V49-SEC10-02: Reloaded `code: Some(...)` historical English SystemNotice variants render fully localized across 7 locales with structured actions intact.
// - INV-V49-SEC10-03: CommandPalette (⌘K) search "新会话" / "rotate" / "new epoch" / "轮换会话" hits data-cmd-rotate-context-epoch without colliding with data-cmd-new-chat, works across non-chat views & full-width sidecar in <= 2 steps, and hides when no/archived session.
// - INV-V49-SEC10-04: 7-locale (incl. pt.json) +12-key parity, 0 FORBIDDEN_RE, 0 Latin-locale CJK leaks, and 4.12.0 version parity.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { TimelineEntry } from '@hexagon/protocol-ts'
import {
  formatProtocolErrorMessage,
  isStructuredSystemNoticeError,
  localizeSystemNoticeMessage,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import { APP_VERSION, DEFAULT_APP_VERSION } from '@/lib/appVersion'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { ChatView } from '@/components/views/ChatView'
import { CommandPalette } from '@/components/shell/CommandPalette'
import { ContextRingTrigger } from '@/components/chat/ContextWindowPopover'
import { TooltipProvider } from '@/components/ui/tooltip'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import uiPackageJson from '../package.json'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ALL_LOCALES = [
  ['en', enLocale],
  ['es', esLocale],
  ['fr', frLocale],
  ['ja', jaLocale],
  ['pt', ptLocale],
  ['zh-CN', zhCnLocale],
  ['zh-TW', zhTwLocale],
] as const

const LATIN_LOCALES = new Set(['en', 'es', 'fr', 'pt'])
const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
const ENGLISH_WORD_RE = /[A-Za-z]{4,}/

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function mountNode(node: ReactNode) {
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

function makeSystemNoticeEntry(
  sessionId: string,
  seq: number,
  message: string,
  code: string | null = null,
  severity: 'info' | 'warning' | 'alert' = 'info',
): TimelineEntry {
  return {
    session_id: sessionId,
    seq,
    timestamp_ms: 1765700000000 + seq * 1000,
    kind: {
      kind: 'system_notice',
      code: code as Extract<TimelineEntry['kind'], { kind: 'system_notice' }>['code'],
      message,
      severity,
    },
  }
}

function setNativeInputValue(input: HTMLInputElement, value: string) {
  const proto = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')
  proto?.set?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

beforeEach(async () => {
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
  })
  demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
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
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  vi.restoreAllMocks()
})

describe('INV-V49-SEC10-01: RESTART_NOTICE and all code: None historical English SystemNotices localize at render time with 0 leak, 0 snapshot mutation, and retry bar intact', () => {
  const CODE_NONE_CASES = [
    {
      name: 'RESTART_NOTICE',
      raw: 'Interrupted during daemon restart.',
      expected: () => i18n.t('chat.systemNoticeDaemonRestart'),
      allowTechWords: false,
    },
    {
      name: 'human review sealed',
      raw: 'Human review sealed the unknown write. Continue with fresh input.',
      expected: () => i18n.t('chat.systemNoticeHumanReviewSealed'),
      allowTechWords: false,
    },
    {
      name: 'human review cancelled',
      raw: 'Human review cancelled the turn. The write outcome remains unknown.',
      expected: () => i18n.t('chat.systemNoticeHumanReviewCancelled'),
      allowTechWords: false,
    },
    {
      name: 'metadata review incomplete',
      raw: 'Review workspace metadata before continuing (integrity scan incomplete). Check .hexagon and MCP configuration, then verify Skill and Hook approvals.',
      expected: () => i18n.t('chat.systemNoticeMetadataReviewIncomplete'),
      allowTechWords: true,
    },
    {
      name: 'metadata review unexpected',
      raw: 'Review workspace metadata before continuing (unexpected file changes). Check .hexagon and MCP configuration, then verify Skill and Hook approvals.',
      expected: () => i18n.t('chat.systemNoticeMetadataReviewUnexpected'),
      allowTechWords: true,
    },
    {
      name: 'plan step version',
      raw: 'Plan p-49 step s-2 -> v3',
      expected: () =>
        i18n.t('chat.systemNoticePlanStepVersion', { planId: 'p-49', stepId: 's-2', version: '3' }),
      allowTechWords: true,
    },
    {
      name: 'patrol project rules',
      raw: 'Review project rules — The selected project has no saved rules.',
      expected: () =>
        `${i18n.t('needsYou.patrolReviewProjectRulesTitle')} — ${i18n.t('needsYou.patrolReviewProjectRulesSummary')}`,
      allowTechWords: false,
    },
    {
      name: 'patrol workspace selection',
      raw: 'Review workspace selection — This bot has no default workspace.',
      expected: () =>
        `${i18n.t('needsYou.patrolReviewWorkspaceTitle')} — ${i18n.t('needsYou.patrolReviewWorkspaceSummary')}`,
      allowTechWords: false,
    },
    {
      name: 'inbox budget multi-option',
      raw: 'Coordinator budget reached. Review the remaining assignments. — Keep stopped, Review limits before retrying',
      expected: () =>
        `${i18n.t('needsYou.coordinatorBudgetReached')} — ${i18n.t('needsYou.haltOptionKeepStopped')}, ${i18n.t('needsYou.haltOptionReviewLimits')}`,
      allowTechWords: false,
    },
    {
      name: 'inbox recovery summary option',
      raw: 'External write requires reconciliation — Keep stopped',
      expected: () =>
        `${i18n.t('needsYou.externalWriteReconciliationSummary')} — ${i18n.t('needsYou.haltOptionKeepStopped')}`,
      allowTechWords: false,
    },
    {
      name: 'demo handoff capsule',
      raw: 'Handoff capsule carried forward: 继续完成第 3 步',
      expected: () =>
        i18n.t('chat.systemNoticeHandoffCarriedForward', { summary: '继续完成第 3 步' }),
      allowTechWords: false,
    },
  ] as const

  it('localizes every code: None SystemNotice across all 7 locales with 0 leak and 0 snapshot mutation', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const bots = useAppStore.getState().bots

    for (const [lang] of ALL_LOCALES) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      for (const tc of CODE_NONE_CASES) {
        expect(isStructuredSystemNoticeError(null, tc.raw), `${tc.name} stays non-structured`).toBe(false)
        const rendered = localizeSystemNoticeMessage(tc.raw)
        expect(rendered, `${lang} ${tc.name}`).toBe(tc.expected())
        if (lang === 'zh-CN' && !tc.allowTechWords) {
          expect(ENGLISH_WORD_RE.test(rendered), `zh-CN leak in ${tc.name}: ${rendered}`).toBe(false)
        }
        if (lang === 'zh-CN') {
          expect(rendered).not.toContain('Interrupted during daemon restart.')
          expect(rendered).not.toContain('Review workspace metadata before continuing')
          expect(rendered).not.toContain('Human review')
          expect(rendered).not.toContain('Handoff capsule carried forward')
        }
      }
    }

    // Mount ChatMessageItem in zh-CN with stored English entries -> renders localized without mutating entry.kind.message
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const entries = CODE_NONE_CASES.map((tc, i) => makeSystemNoticeEntry(sid, 100 + i, tc.raw, null, 'info'))
    const rawSnapshotBefore = entries.map((e) => (e.kind.kind === 'system_notice' ? e.kind.message : ''))
    const el = await mountNode(
      <div>
        {entries.map((entry) => (
          <ChatMessageItem
            key={entry.seq}
            entry={entry}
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
            backendDisplayName={(id) => id}
            forcedExpandedCalls={{}}
            highlightedCallId={null}
            resolvingToolApprovalId={null}
            onReply={() => {}}
          />
        ))}
      </div>,
    )

    for (let i = 0; i < CODE_NONE_CASES.length; i += 1) {
      const tc = CODE_NONE_CASES[i]!
      const row = el.querySelector<HTMLElement>(`[data-entry-seq="${100 + i}"]`)!
      expect(row).not.toBeNull()
      expect(row.textContent).toBe(tc.expected())
      // Stored snapshot entry remains untouched verbatim
      const entryKind = entries[i]!.kind
      expect(entryKind.kind === 'system_notice' ? entryKind.message : '').toBe(
        rawSnapshotBefore[i],
      )
    }
  })

  it('preserves bottom [data-slot="retry-last-turn-bar"] in ChatView when RESTART_NOTICE follows an unanswered user message', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const sid = useAppStore.getState().activeSessionId!
    const existingSnap = useAppStore.getState().snapshots[sid]!
    const restartSnapshot = {
      ...existingSnap,
      entries: [
        {
          session_id: sid,
          seq: 1,
          timestamp_ms: 1765700001000,
          kind: {
            kind: 'user_message' as const,
            text: '继续处理最后两项修复',
            attachments: [],
            mentions: [],
          },
        },
        makeSystemNoticeEntry(sid, 2, 'Interrupted during daemon restart.', null, 'info'),
      ],
    }

    await act(async () => {
      useAppStore.setState((s) => ({
        activeView: 'chat',
        snapshots: { ...s.snapshots, [sid]: restartSnapshot },
        sessionErrors: {},
      }))
    })

    const el = await mountNode(<ChatView />)
    const noticeEl = el.querySelector<HTMLElement>('[data-entry-seq="2"]')!
    expect(noticeEl).not.toBeNull()
    expect(noticeEl.textContent).toBe(zhCnLocale.chat.systemNoticeDaemonRestart)
    expect(noticeEl.textContent).not.toContain('Interrupted during daemon restart.')

    // Stored snapshot entry text was NOT mutated
    const storedEntry = useAppStore.getState().snapshots[sid]!.entries[1]!
    expect(storedEntry.kind.kind === 'system_notice' ? storedEntry.kind.message : '').toBe(
      'Interrupted during daemon restart.',
    )

    // Bottom retry bar remains intact
    const retryBar = el.querySelector<HTMLElement>('[data-slot="retry-last-turn-bar"]')
    expect(retryBar).not.toBeNull()
    expect(retryBar?.querySelector('[data-retry-last-turn-btn]')).not.toBeNull()
  })
})

describe('INV-V49-SEC10-02: Reloaded code: Some(...) historical English SystemNotice variants fully localized across 7 locales', () => {
  const CODE_SOME_CASES = [
    {
      name: 'Unverified native action',
      code: 'unknown_side_effect_in_flight' as const,
      raw: 'Unverified native action',
      expectedTitle: () => i18n.t('errors.unknownSideEffect'),
      expectedPrimaryAction: 'inspect_unknown_side_effect' as const,
    },
    {
      name: 'Offline demo simulated unresolved effect',
      code: 'unknown_side_effect_in_flight' as const,
      raw: 'Offline demo · simulated unresolved effect',
      expectedTitle: () => i18n.t('errors.unknownSideEffect'),
      expectedPrimaryAction: 'inspect_unknown_side_effect' as const,
    },
    {
      name: 'Group loop detected',
      code: 'quota_exhausted' as const,
      raw: 'Group loop detected. Automatic handoff stopped.',
      expectedTitle: () => i18n.t('chat.systemNoticeGroupLoopStopped'),
      expectedPrimaryAction: null,
    },
    {
      name: 'Group handoff unavailable',
      code: 'quota_exhausted' as const,
      raw: 'Group handoff unavailable.',
      expectedTitle: () => i18n.t('chat.systemNoticeGroupHandoffUnavailable'),
      expectedPrimaryAction: null,
    },
    {
      name: 'Spend limit stopped',
      code: 'quota_exhausted' as const,
      raw: 'The spend limit or an unknown price stopped this request.',
      expectedTitle: () => i18n.t('chat.systemNoticeSpendLimitStopped'),
      expectedPrimaryAction: null,
    },
    {
      name: 'Approaching daily spend limit',
      code: 'quota_exhausted' as const,
      raw: 'Approaching the daily spend limit.',
      expectedTitle: () => i18n.t('quota.localSpendWarnDesc'),
      expectedPrimaryAction: null,
    },
    {
      name: 'Reloaded backend_blocked TurnFailureDiagnostic',
      code: 'policy_hard_refusal' as const,
      raw: 'This native engine cannot run with the current local login or permissions.',
      expectedTitle: () =>
        i18n.t('chat.structuredErrors.backendBlockedTitle', {
          engine: i18n.t('chat.structuredErrors.defaultEngine'),
        }),
      expectedPrimaryAction: 'open_permissions_settings' as const,
    },
    {
      name: 'Reloaded workspace_required TurnFailureDiagnostic',
      code: 'policy_hard_refusal' as const,
      raw: 'Bind a workspace to use this operation.',
      expectedTitle: () => i18n.t('chat.structuredErrors.workspaceRequiredTitle'),
      expectedPrimaryAction: 'bind_workspace' as const,
    },
    {
      name: 'Reloaded cli_unauthenticated TurnFailureDiagnostic',
      code: 'auth_expired' as const,
      raw: 'Sign in to the engine again to continue.',
      expectedTitle: () =>
        i18n.t('chat.structuredErrors.unauthTitle', {
          engine: i18n.t('chat.structuredErrors.defaultEngine'),
        }),
      expectedPrimaryAction: 'open_engines_usage' as const,
    },
    {
      name: 'Reloaded backend_transient TurnFailureDiagnostic',
      code: 'backend_unavailable' as const,
      raw: 'The engine is temporarily unavailable. Try again or switch engines.',
      expectedTitle: () =>
        i18n.t('chat.structuredErrors.transientTitle', {
          model: i18n.t('chat.structuredErrors.defaultModel'),
        }),
      expectedPrimaryAction: 'retry_last_turn' as const,
    },
    {
      name: 'Reloaded quota_exhausted TurnFailureDiagnostic',
      code: 'quota_exhausted' as const,
      raw: 'This engine has no remaining quota.',
      expectedTitle: () => i18n.t('errors.quotaExhausted'),
      expectedPrimaryAction: null,
    },
    {
      name: 'Reloaded policy_hard_refusal TurnFailureDiagnostic',
      code: 'policy_hard_refusal' as const,
      raw: 'The current permissions do not allow this operation.',
      expectedTitle: () => i18n.t('errors.currentPermissionsDeniedTitle'),
      expectedPrimaryAction: null,
    },
    {
      name: 'Reloaded generic TurnFailureDiagnostic',
      code: 'internal' as const,
      raw: 'The turn could not be completed.',
      expectedTitle: () => i18n.t('errors.turnNotCompletedTitle'),
      expectedPrimaryAction: null,
    },
    {
      name: 'Memory rollback conflicts',
      code: 'conflict' as const,
      raw: 'Memory rollback conflicts for turn turn-42: preserved [note-1, note-2]',
      expectedTitle: () =>
        i18n.t('chat.systemNoticeMemoryRollbackConflict', {
          turnId: 'turn-42',
          details: 'note-1, note-2',
        }),
      expectedPrimaryAction: null,
    },
  ] as const

  it('localizes all reloaded code: Some(...) SystemNotice variants across all 7 locales and renders cleanly via ChatMessageItem', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const bots = useAppStore.getState().bots

    for (const [lang] of ALL_LOCALES) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      for (const tc of CODE_SOME_CASES) {
        const model = parseStructuredChatError({
          code: tc.code,
          message: tc.raw,
          details: tc.raw,
        })
        expect(model.title, `${lang} parseStructuredChatError(${tc.name})`).toBe(tc.expectedTitle())
        if (tc.expectedPrimaryAction) {
          expect(model.primaryAction?.kind, `${lang} primaryAction(${tc.name})`).toBe(
            tc.expectedPrimaryAction,
          )
        }
        const toast = formatProtocolErrorMessage({
          code: tc.code,
          message: tc.raw,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
        expect(toast, `${lang} formatProtocolErrorMessage(${tc.name})`).toBe(tc.expectedTitle())
        if (lang === 'zh-CN' && tc.name !== 'Memory rollback conflicts') {
          expect(ENGLISH_WORD_RE.test(model.title), `zh-CN leak in ${tc.name}: ${model.title}`).toBe(
            false,
          )
        }
      }
    }

    // Verify rendered DOM in zh-CN via ChatMessageItem
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const entries = CODE_SOME_CASES.map((tc, i) =>
      makeSystemNoticeEntry(sid, 200 + i, tc.raw, tc.code, 'warning'),
    )
    const el = await mountNode(
      <div>
        {entries.map((entry) => (
          <ChatMessageItem
            key={entry.seq}
            entry={entry}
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
            backendDisplayName={(id) => id}
            forcedExpandedCalls={{}}
            highlightedCallId={null}
            resolvingToolApprovalId={null}
            onReply={() => {}}
          />
        ))}
      </div>,
    )

    for (let i = 0; i < CODE_SOME_CASES.length; i += 1) {
      const tc = CODE_SOME_CASES[i]!
      const titleEl = el.querySelector<HTMLElement>(
        `[data-entry-seq="${200 + i}"] [data-structured-error-title]`,
      )!
      expect(titleEl, `title rendered for ${tc.name}`).not.toBeNull()
      expect(titleEl.textContent).toBe(tc.expectedTitle())
    }
  })
})

describe('INV-V49-SEC10-03: CommandPalette (⌘K) search & <= 2-step rotation via data-cmd-rotate-context-epoch', () => {
  it('matches "新会话", "rotate", "new epoch", "轮换会话" without colliding with data-cmd-new-chat', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
      useAppStore.setState({ commandPaletteOpen: true, activeView: 'chat' })
    })

    await mountNode(<CommandPalette />)
    const input = document.querySelector<HTMLInputElement>('[data-slot="command-input"]')!
    expect(input).not.toBeNull()

    for (const query of ['新会话', 'rotate', 'new epoch', '轮换会话']) {
      await act(async () => {
        setNativeInputValue(input, query)
      })
      const rotateItem = document.querySelector<HTMLElement>('[data-cmd-rotate-context-epoch]')
      const newChatItem = document.querySelector<HTMLElement>('[data-cmd-new-chat]')
      expect(rotateItem, `query "${query}" hits data-cmd-rotate-context-epoch`).not.toBeNull()
      expect(newChatItem, `query "${query}" must NOT collide with data-cmd-new-chat`).toBeNull()
      expect(rotateItem?.textContent).toContain(zhCnLocale.palette.cmdRotateContextEpoch)
    }

    // Conversely, searching "新建对话" hits data-cmd-new-chat
    await act(async () => {
      setNativeInputValue(input, '新建对话')
    })
    expect(document.querySelector('[data-cmd-new-chat]')).not.toBeNull()
    expect(document.querySelector('[data-cmd-rotate-context-epoch]')).toBeNull()
  })

  it('switches from non-chat view + exits full-width sidecar, opens ContextWindowPopover on next tick, and completes rotation in <= 2 steps', async () => {
    const origRotateContextEpoch = useAppStore.getState().rotateContextEpoch
    vi.useFakeTimers()
    try {
      await act(async () => {
        await i18n.changeLanguage('zh-CN')
      })
      const sid = useAppStore.getState().activeSessionId!
      const rotateSpy = vi
        .fn()
        .mockResolvedValue({} as Awaited<ReturnType<typeof origRotateContextEpoch>>)

      await act(async () => {
        useAppStore.setState({
          activeView: 'usage',
          sidecarOpen: true,
          sidecarFullWidth: true,
          commandPaletteOpen: true,
          rotateContextEpoch: rotateSpy,
        })
      })

      // Harness mounts CommandPalette always, and mounts ContextRingTrigger ONLY when activeView === 'chat' && !(sidecarOpen && sidecarFullWidth)
      function Harness() {
        const activeView = useAppStore((s) => s.activeView)
        const sidecarOpen = useAppStore((s) => s.sidecarOpen)
        const sidecarFullWidth = useAppStore((s) => s.sidecarFullWidth)
        const activeSessionId = useAppStore((s) => s.activeSessionId)
        const showChatMain = activeView === 'chat' && !(sidecarOpen && sidecarFullWidth)
        return (
          <>
            <CommandPalette />
            {showChatMain && activeSessionId && (
              <ContextRingTrigger
                sessionId={activeSessionId}
                usage={null}
                onCompact={async () => true}
              />
            )}
          </>
        )
      }

      await mountNode(<Harness />)
      expect(document.querySelector('[data-slot="context-window-popover"]')).toBeNull()

      // Step 1: search "新会话" and click/select data-cmd-rotate-context-epoch
      const input = document.querySelector<HTMLInputElement>('[data-slot="command-input"]')!
      await act(async () => {
        setNativeInputValue(input, '新会话')
      })
      const rotateItem = document.querySelector<HTMLElement>('[data-cmd-rotate-context-epoch]')!
      expect(rotateItem).not.toBeNull()

      await act(async () => {
        rotateItem.click()
      })

      // Immediately switches to chat and exits full-width sidecar (so ContextRingTrigger mounts before macrotask fires!)
      expect(useAppStore.getState().commandPaletteOpen).toBe(false)
      expect(useAppStore.getState().activeView).toBe('chat')
      expect(useAppStore.getState().sidecarFullWidth).toBe(false)

      // Macrotask triggers requestContextPopoverOpen -> ContextWindowPopover opens!
      await act(async () => {
        vi.advanceTimersByTime(10)
        await Promise.resolve()
        await Promise.resolve()
        await Promise.resolve()
      })
      const popover = document.querySelector<HTMLElement>('[data-slot="context-window-popover"]')
      expect(popover).not.toBeNull()

      // Step 2: confirm primary CTA -> rotates context epoch in <= 2 steps
      const primaryCta = popover!.querySelector<HTMLButtonElement>('[data-context-new-session-cta]')!
      expect(primaryCta).not.toBeNull()
      await act(async () => {
        primaryCta.click()
        await Promise.resolve()
        await Promise.resolve()
        await Promise.resolve()
      })
      expect(rotateSpy).toHaveBeenCalledTimes(1)
      expect(rotateSpy.mock.calls[0]?.[0]?.sessionId).toBe(sid)
    } finally {
      await act(async () => {
        useAppStore.setState({ rotateContextEpoch: origRotateContextEpoch })
      })
      vi.useRealTimers()
    }
  })

  it('hides data-cmd-rotate-context-epoch when there is no active session or when active session is archived', async () => {
    const sid = useAppStore.getState().activeSessionId!

    // 1. No active session
    await act(async () => {
      useAppStore.setState({ activeSessionId: null, commandPaletteOpen: true })
    })
    await mountNode(<CommandPalette />)
    expect(document.querySelector('[data-cmd-rotate-context-epoch]')).toBeNull()
    expect(document.querySelector('[data-cmd-new-chat]')).not.toBeNull()

    // 2. Archived active session
    const snap = useAppStore.getState().snapshots[sid]!
    await act(async () => {
      useAppStore.setState((s) => ({
        activeSessionId: sid,
        commandPaletteOpen: true,
        snapshots: {
          ...s.snapshots,
          [sid]: {
            ...snap,
            summary: { ...snap.summary, archived: true },
          },
        },
      }))
    })
    expect(document.querySelector('[data-cmd-rotate-context-epoch]')).toBeNull()
    expect(document.querySelector('[data-cmd-new-chat]')).not.toBeNull()
  })
})

describe('INV-V49-SEC10-04: 7-locale (incl. pt.json) +12-key parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and 4.12.0 version parity', () => {
  const NEW_12_KEYS: ReadonlyArray<readonly ['chat' | 'palette', string]> = [
    ['chat', 'systemNoticeDaemonRestart'],
    ['chat', 'systemNoticeHumanReviewSealed'],
    ['chat', 'systemNoticeHumanReviewCancelled'],
    ['chat', 'systemNoticeMetadataReviewIncomplete'],
    ['chat', 'systemNoticeMetadataReviewUnexpected'],
    ['chat', 'systemNoticePlanStepVersion'],
    ['chat', 'systemNoticeHandoffCarriedForward'],
    ['chat', 'systemNoticeGroupLoopStopped'],
    ['chat', 'systemNoticeGroupHandoffUnavailable'],
    ['chat', 'systemNoticeSpendLimitStopped'],
    ['chat', 'systemNoticeMemoryRollbackConflict'],
    ['palette', 'cmdRotateContextEpoch'],
  ]

  function extractPlaceholders(s: string): string[] {
    return [...s.matchAll(/\{\{\s*([\w.-]+)\s*\}\}/g)].map((m) => m[1]!).sort()
  }

  it('verifies all +12 keys across all 7 locales (incl. pt.json) have parity, matching placeholders, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and 4.19.0 version parity', () => {
    expect(NEW_12_KEYS).toHaveLength(12)
    expect(DEFAULT_APP_VERSION).toBe('4.19.0')
    expect(APP_VERSION).toBe('4.19.0')
    expect(uiPackageJson.version).toBe('4.19.0')

    for (const [ns, key] of NEW_12_KEYS) {
      const enVal = (enLocale[ns] as Record<string, string>)[key]
      expect(typeof enVal, `en.${ns}.${key}`).toBe('string')
      const wantPlaceholders = extractPlaceholders(enVal)

      for (const [lang, locale] of ALL_LOCALES) {
        const val = (locale[ns] as Record<string, string>)[key]
        expect(typeof val, `${lang}.${ns}.${key} defined`).toBe('string')
        expect(val.trim().length, `${lang}.${ns}.${key} non-empty`).toBeGreaterThan(0)
        expect(extractPlaceholders(val), `${lang}.${ns}.${key} placeholders`).toEqual(wantPlaceholders)
        expect(FORBIDDEN_RE.test(val), `${lang}.${ns}.${key} FORBIDDEN_RE: ${val}`).toBe(false)
        if (LATIN_LOCALES.has(lang)) {
          expect(CJK_RE.test(val), `${lang}.${ns}.${key} Latin CJK leak: ${val}`).toBe(false)
        }
      }
    }
  })
})
