// V491-PREAUDIT-UI §2 + §3 Regression Suite
// - INV-V49-SEC2-08: Localizes all 4 backend bare English strings across all 7 locales with 0 English leak in zh-CN and 0 duplicate title+reason.
// - INV-V49-SEC2-09: RichToolReceiptCard distinguishes system turn-closed pending approval ("Approval closed without authorization", no Ban/⊘, no 已拒绝) from human rejection (keeps Ban/⊘ + 已拒绝).
// - INV-V49-SEC3-07: AppShell & NeedsYouView distinguish live non-restart ("Live external write requires reconciliation", 0 重启/restart) vs restart ("External write requires reconciliation") and localize all 4 backend recovery.rs summary strings across all 7 locales via single shared helper.
// - INV-V49-SEC3-08: store.ts refreshes recovery checkpoints on turn_completed, turn_cancelled, and non-unknown-side-effect turn_failed ONLY when recoveryQueue.entries.length > 0 (0 calls when empty; preserves unknown_side_effect_in_flight refresh).
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  NeedsYouEntry,
  RecoveryCheckpointSummary,
  RecoveryQueueSnapshot,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import {
  formatProtocolErrorMessage,
  isApprovalClosedWithoutAuthMessage,
  isLiveRecoverySummary,
  isStructuredSystemNoticeError,
  localizeRecoverySummary,
  localizeToolReceiptSummary,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import { ProtocolErrorException, type HexClient } from '@/transport'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { StructuredErrorCard } from '@/components/chat/StructuredErrorCard'
import { AppShell } from '@/components/shell/AppShell'
import { NeedsYouView } from '@/components/views/NeedsYouView'
import { TooltipProvider } from '@/components/ui/tooltip'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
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
const ENGLISH_WORD_RE = /[A-Za-z]{3,}/
const RESTART_WORD_RE = /重启|重啟|\brestart\b|再起動|reinicio|reinício|redémarrage/i

const ORIG_STORE_ACTIONS = (() => {
  const s = useAppStore.getState()
  return {
    refreshRecoveryCheckpoints: s.refreshRecoveryCheckpoints,
    refreshNeedsYou: s.refreshNeedsYou,
    refreshSessionSnapshot: s.refreshSessionSnapshot,
    refreshAskWizards: s.refreshAskWizards,
  }
})()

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

function tokensOf(el: Element): string[] {
  return (el.getAttribute('class') ?? '').split(/\s+/).filter(Boolean)
}

function makeCheckpoint(
  commandId: string,
  sessionId: string,
  summary: string,
  overrides?: Partial<RecoveryCheckpointSummary>,
): RecoveryCheckpointSummary {
  return {
    command_id: commandId,
    action_id: `act-${commandId}`,
    session_id: sessionId,
    turn_id: `turn-${commandId}`,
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
    summary,
    ...overrides,
  }
}

function makeQueue(entries: RecoveryCheckpointSummary[]): RecoveryQueueSnapshot {
  return {
    auto_resume_safe_count: 0,
    human_review_required_count: entries.filter((e) => e.status === 'review').length,
    halted_count: entries.filter((e) => e.status === 'halted').length,
    entries,
  }
}

function makeNeedsYouRecoveryEntry(
  itemId: string,
  cp: RecoveryCheckpointSummary,
  workspaceScopeId: string | null = null,
): NeedsYouEntry {
  return {
    item_id: itemId,
    rev: 1,
    severity: 'high',
    title: 'Recovery review',
    summary: cp.summary,
    workspace_scope_id: workspaceScopeId,
    bot_id: null,
    requires_host_approval_receipt: true,
    created_at_ms: 1765700000000,
    detail: {
      kind: 'recovery_checkpoint',
      entry: cp,
    },
  }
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
    useAppStore.setState(ORIG_STORE_ACTIONS)
  })
  vi.restoreAllMocks()
})

describe('INV-V49-SEC2-08: 7-locale localization of 4 bare backend English strings (0 English leak, 0 duplicate title+reason)', () => {
  const TARGET_CASES = [
    {
      raw: 'The current permissions do not allow this operation.',
      code: 'policy_hard_refusal' as const,
      expectedTitleKey: 'errors.currentPermissionsDeniedTitle',
      expectedReasonKey: 'errors.policyDeniedHint',
    },
    {
      raw: 'The turn could not be completed.',
      code: 'internal' as const,
      expectedTitleKey: 'errors.turnNotCompletedTitle',
      expectedReasonKey: 'errors.turnNotCompletedHint',
    },
    {
      raw: 'Group operation denied',
      code: 'policy_hard_refusal' as const,
      expectedTitleKey: 'errors.groupOperationDeniedTitle',
      expectedReasonKey: 'errors.groupOperationDeniedHint',
    },
    {
      raw: 'Approval closed without authorization',
      code: 'user_cancelled' as const,
      expectedTitleKey: 'errors.approvalClosedWithTurnTitle',
      expectedReasonKey: 'errors.approvalClosedWithTurnHint',
    },
  ]

  it('localizes all 4 backend English strings across all 7 locales with 0 English leak in zh-CN and 0 duplicate title+reason', async () => {
    for (const [lang] of ALL_LOCALES) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })

      for (const tc of TARGET_CASES) {
        const parsed = parseStructuredChatError({
          code: tc.code,
          message: tc.raw,
          details: tc.raw,
        })
        expect(parsed.title, `${lang} parseStructuredChatError title for "${tc.raw}"`).toBe(
          i18n.t(tc.expectedTitleKey),
        )
        expect(parsed.reason, `${lang} parseStructuredChatError reason for "${tc.raw}"`).toBe(
          i18n.t(tc.expectedReasonKey),
        )
        expect(parsed.title).not.toBe(parsed.reason)

        const parsedNoCode = parseStructuredChatError({ message: tc.raw })
        expect(parsedNoCode.title).toBe(i18n.t(tc.expectedTitleKey))
        expect(parsedNoCode.reason).toBe(i18n.t(tc.expectedReasonKey))
        expect(parsedNoCode.title).not.toBe(parsedNoCode.reason)

        const toast = formatProtocolErrorMessage({
          code: tc.code,
          message: tc.raw,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
        expect(toast, `${lang} formatProtocolErrorMessage for "${tc.raw}"`).toBe(
          i18n.t(tc.expectedTitleKey),
        )

        const receiptSummary = localizeToolReceiptSummary(tc.raw, { failed: true })
        expect(receiptSummary.trim().length).toBeGreaterThan(0)
        expect(isStructuredSystemNoticeError(null, tc.raw)).toBe(true)

        if (lang === 'zh-CN') {
          expect(ENGLISH_WORD_RE.test(parsed.title), `zh-CN title English leak: ${parsed.title}`).toBe(false)
          expect(ENGLISH_WORD_RE.test(parsed.reason), `zh-CN reason English leak: ${parsed.reason}`).toBe(false)
          expect(ENGLISH_WORD_RE.test(toast), `zh-CN toast English leak: ${toast}`).toBe(false)
          expect(
            ENGLISH_WORD_RE.test(receiptSummary),
            `zh-CN receipt summary English leak: ${receiptSummary}`,
          ).toBe(false)
        }
      }
    }
  })

  it('prevents duplicate title+reason for bare PolicyHardRefusal, PolicyDenied-prefixed phrases, and renders StructuredErrorCard cleanly in zh-CN', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    // Bare PolicyHardRefusal enum must never duplicate policyHardRefusal in both title and reason
    const barePolicy = parseStructuredChatError({
      code: 'policy_hard_refusal',
      message: 'PolicyHardRefusal',
    })
    expect(barePolicy.title).toBe(zhCnLocale.errors.policyHardRefusal)
    expect(barePolicy.reason).toBe('')
    expect(barePolicy.title).not.toBe(barePolicy.reason)

    // PolicyDenied-prefixed backend phrases never leak raw English in zh-CN
    const prefixedGroup = parseStructuredChatError({
      code: 'policy_hard_refusal',
      message: 'PolicyDenied: Group operation denied',
    })
    expect(prefixedGroup.title).toBe(zhCnLocale.errors.groupOperationDeniedTitle)
    expect(prefixedGroup.reason).toBe(zhCnLocale.errors.groupOperationDeniedHint)
    expect(ENGLISH_WORD_RE.test(`${prefixedGroup.title} ${prefixedGroup.reason}`)).toBe(false)

    // Specific code (quota_exhausted) with fallback "The turn could not be completed." uses specific quota copy
    const quotaFallback = parseStructuredChatError({
      code: 'quota_exhausted',
      message: 'The turn could not be completed.',
    })
    expect(quotaFallback.title).toBe(zhCnLocale.errors.quotaExhausted)
    expect(quotaFallback.reason).toBe('')

    // StructuredErrorCard DOM renders 0 raw English in zh-CN
    const permModel = parseStructuredChatError({
      code: 'policy_hard_refusal',
      message: 'The current permissions do not allow this operation.',
    })
    const el = await mountNode(
      <StructuredErrorCard model={permModel} onAction={() => {}} />,
    )
    const titleEl = el.querySelector('[data-structured-error-title]')!
    const reasonEl = el.querySelector('[data-structured-error-reason]')!
    expect(titleEl.textContent).toBe(zhCnLocale.errors.currentPermissionsDeniedTitle)
    expect(reasonEl.textContent).toBe(zhCnLocale.errors.policyDeniedHint)
    expect(titleEl.textContent).not.toBe(reasonEl.textContent)
    expect(ENGLISH_WORD_RE.test(`${titleEl.textContent ?? ''} ${reasonEl.textContent ?? ''}`)).toBe(false)
  })

  it('keeps 7-locale parity, 0 FORBIDDEN_RE hits, 0 Latin CJK leaks, and 0 restart words in live recovery keys', () => {
    const newKeys: Array<[keyof typeof enLocale, string]> = [
      ['errors', 'currentPermissionsDeniedTitle'],
      ['errors', 'turnNotCompletedTitle'],
      ['errors', 'turnNotCompletedHint'],
      ['errors', 'groupOperationDeniedTitle'],
      ['errors', 'groupOperationDeniedHint'],
      ['errors', 'approvalClosedWithTurnTitle'],
      ['errors', 'approvalClosedWithTurnHint'],
      ['toolCard', 'approvalClosedWithTurn'],
      ['toolCard', 'approvalClosedWithTurnHint'],
      ['recovery', 'bannerTitleLive'],
      ['recovery', 'bannerUnknownWriteLive'],
      ['recovery', 'bannerPendingApprovalLive'],
      ['needsYou', 'liveExternalWriteReconciliationSummary'],
      ['needsYou', 'separateApprovalRequiredSummary'],
      ['needsYou', 'localProjectionSummary'],
    ]

    const liveKeys = new Set([
      'recovery.bannerTitleLive',
      'recovery.bannerUnknownWriteLive',
      'recovery.bannerPendingApprovalLive',
      'needsYou.liveExternalWriteReconciliationSummary',
    ])

    for (const [lang, locale] of ALL_LOCALES) {
      for (const [ns, key] of newKeys) {
        const section = locale[ns] as Record<string, string>
        const val = section[key]
        expect(typeof val, `${lang}.${ns}.${key} defined`).toBe('string')
        expect(val.trim().length, `${lang}.${ns}.${key} non-empty`).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(val), `${lang}.${ns}.${key} FORBIDDEN_RE: ${val}`).toBe(false)
        if (LATIN_LOCALES.has(lang)) {
          expect(CJK_RE.test(val), `${lang}.${ns}.${key} Latin CJK leak: ${val}`).toBe(false)
        }
        if (liveKeys.has(`${ns}.${key}`)) {
          expect(RESTART_WORD_RE.test(val), `${lang}.${ns}.${key} must never mention restart: ${val}`).toBe(false)
        }
      }
    }
  })
})

describe('INV-V49-SEC2-09: RichToolReceiptCard distinguishes system turn-closed approval vs explicit human rejection', () => {
  function makeTurnClosedApprovalReceipt(
    summary = 'Approval closed without authorization',
  ): ToolReceiptSummary {
    return {
      call_id: 'call-closed-turn-1',
      tool_name: 'native_command',
      tier: 'write_or_command_card',
      status: 'failed',
      summary,
      affected_target: "node -p 'require.resolve(\"playwright\")'",
      payload: {
        kind: 'approval',
        approval_id: 'appr-closed-turn-1',
        tool_name: 'native_command',
        target: "node -p 'require.resolve(\"playwright\")'",
        tier: 'l2',
        requires_host_approval_receipt: false,
        resolution: 'rejected',
      },
    }
  }

  function makeHumanRejectedApprovalReceipt(): ToolReceiptSummary {
    return {
      call_id: 'call-human-reject-1',
      tool_name: 'native_command',
      tier: 'write_or_command_card',
      status: 'failed',
      summary: 'User denied tool execution',
      affected_target: "node -p 'require.resolve(\"playwright\")'",
      payload: {
        kind: 'approval',
        approval_id: 'appr-human-reject-1',
        tool_name: 'native_command',
        target: "node -p 'require.resolve(\"playwright\")'",
        tier: 'l2',
        requires_host_approval_receipt: false,
        resolution: 'rejected',
      },
    }
  }

  it('case-insensitively detects "Approval closed without authorization"', () => {
    expect(isApprovalClosedWithoutAuthMessage('Approval closed without authorization')).toBe(true)
    expect(isApprovalClosedWithoutAuthMessage('approval closed without authorization.')).toBe(true)
    expect(isApprovalClosedWithoutAuthMessage('RPC error (-32003): APPROVAL CLOSED WITHOUT AUTHORIZATION')).toBe(true)
    expect(isApprovalClosedWithoutAuthMessage('User denied tool execution')).toBe(false)
    expect(isApprovalClosedWithoutAuthMessage(null)).toBe(false)
  })

  it.each([
    {
      lang: 'zh-CN',
      expectedClosedLabel: zhCnLocale.toolCard.approvalClosedWithTurn,
      expectedClosedNote: zhCnLocale.toolCard.approvalClosedWithTurnHint,
      expectedRejectedLabel: zhCnLocale.toolCard.rejected,
      forbiddenFailedLabel: '失败',
    },
    {
      lang: 'en',
      expectedClosedLabel: enLocale.toolCard.approvalClosedWithTurn,
      expectedClosedNote: enLocale.toolCard.approvalClosedWithTurnHint,
      expectedRejectedLabel: enLocale.toolCard.rejected,
      forbiddenFailedLabel: 'Failed',
    },
  ])(
    'renders neutral system-closed card (no Ban/⊘, no rejected copy, 0 red) while preserving human rejection Ban/⊘ under $lang',
    async ({ lang, expectedClosedLabel, expectedClosedNote, expectedRejectedLabel, forbiddenFailedLabel }) => {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })

      const el = await mountNode(
        <div>
          <RichToolReceiptCard
            receipt={makeTurnClosedApprovalReceipt('approval closed without authorization')}
            turnId="turn-closed-1"
            sessionId="sess-demo-repo"
          />
          <RichToolReceiptCard
            receipt={makeHumanRejectedApprovalReceipt()}
            turnId="turn-human-1"
            sessionId="sess-demo-repo"
          />
        </div>,
      )

      // 1. System turn-closed approval card
      const closedCard = el.querySelector<HTMLElement>('[data-tool-call-id="call-closed-turn-1"]')!
      expect(closedCard).not.toBeNull()
      expect(closedCard.getAttribute('data-tool-status')).toBe('failed')
      expect(closedCard.getAttribute('data-tool-approval-closed')).toBe('true')

      const closedHeaderBtn = closedCard.querySelector<HTMLButtonElement>('button[aria-expanded]')!
      expect(closedHeaderBtn.textContent).toContain(expectedClosedLabel)
      expect(closedHeaderBtn.textContent).not.toContain(expectedRejectedLabel)
      expect(closedHeaderBtn.textContent).not.toContain(forbiddenFailedLabel)
      expect(closedHeaderBtn.textContent).not.toContain('Approval closed without authorization')

      // Must NOT render Ban (⊘) or red XCircle; must render neutral CircleMinus
      expect(closedCard.querySelector('.lucide-ban')).toBeNull()
      expect(closedCard.querySelector('.lucide-circle-x')).toBeNull()
      const closedIcon = closedCard.querySelector('.lucide-circle-minus')!
      expect(closedIcon).not.toBeNull()
      expect(tokensOf(closedIcon)).toContain('text-ink-3')

      // Expand details and verify neutral resolution pill + hint + 0 red tokens + 0 rejected text
      await act(async () => {
        closedHeaderBtn.click()
      })
      const closedPill = closedCard.querySelector<HTMLElement>('[data-approval-resolution="closed_with_turn"]')!
      expect(closedPill).not.toBeNull()
      expect(closedPill.textContent).toContain(expectedClosedLabel)
      expect(closedPill.textContent).not.toContain(expectedRejectedLabel)
      const closedNote = closedCard.querySelector<HTMLElement>('[data-approval-closed-note]')!
      expect(closedNote).not.toBeNull()
      expect(closedNote.textContent).toBe(expectedClosedNote)

      const allClosedNodes = Array.from(closedCard.querySelectorAll('*'))
      expect(allClosedNodes.filter((n) => tokensOf(n).includes('text-red-ink'))).toHaveLength(0)
      expect(allClosedNodes.filter((n) => tokensOf(n).includes('bg-red'))).toHaveLength(0)

      // 2. Explicit human rejection control preserves Ban (⊘) + neutral Rejected/已拒绝
      const humanCard = el.querySelector<HTMLElement>('[data-tool-call-id="call-human-reject-1"]')!
      expect(humanCard).not.toBeNull()
      expect(humanCard.getAttribute('data-tool-approval-closed')).toBeNull()
      expect(humanCard.querySelector('.lucide-ban')).not.toBeNull()
      expect(humanCard.querySelector('.lucide-circle-minus')).toBeNull()
      const humanHeaderBtn = humanCard.querySelector<HTMLButtonElement>('button[aria-expanded]')!
      expect(humanHeaderBtn.textContent).toContain(expectedRejectedLabel)
      expect(humanHeaderBtn.textContent).not.toContain(expectedClosedLabel)
    },
  )
})

describe('INV-V49-SEC3-07: AppShell & NeedsYouView live vs restart recovery copy and all 4 backend summary localizations', () => {
  const FOUR_BACKEND_SUMMARIES = [
    {
      raw: 'Live external write requires reconciliation',
      key: 'needsYou.liveExternalWriteReconciliationSummary',
    },
    {
      raw: 'External write requires reconciliation',
      key: 'needsYou.externalWriteReconciliationSummary',
    },
    {
      raw: 'Separate approval required',
      key: 'needsYou.separateApprovalRequiredSummary',
    },
    {
      raw: 'Local projection',
      key: 'needsYou.localProjectionSummary',
    },
  ] as const

  it('localizes all 4 backend recovery.rs summary strings across all 7 locales via shared localizeRecoverySummary', async () => {
    expect(isLiveRecoverySummary('Live external write requires reconciliation')).toBe(true)
    expect(isLiveRecoverySummary('External write requires reconciliation')).toBe(false)
    expect(isLiveRecoverySummary('Separate approval required')).toBe(false)
    expect(isLiveRecoverySummary('Local projection')).toBe(false)

    for (const [lang] of ALL_LOCALES) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      for (const item of FOUR_BACKEND_SUMMARIES) {
        const localized = localizeRecoverySummary(item.raw)
        expect(localized, `${lang} localizeRecoverySummary("${item.raw}")`).toBe(i18n.t(item.key))
        if (lang === 'zh-CN') {
          expect(ENGLISH_WORD_RE.test(localized), `zh-CN recovery summary English leak: ${localized}`).toBe(false)
        }
      }
    }
  })

  it.each([
    { lang: 'zh-CN', locale: zhCnLocale },
    { lang: 'en', locale: enLocale },
  ])(
    'AppShell distinguishes live non-restart (0 重启/restart) vs restart recovery banners and localizes all 4 summaries under $lang',
    async ({ lang, locale }) => {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      const st = useAppStore.getState()
      const sid =
        st.sessions.find((s) => s.workspace.kind !== 'unbound')?.session_id ??
        st.activeSessionId!

      // 1. Live non-restart entry -> bannerTitleLive + bannerUnknownWriteLive + ZERO restart words
      await act(async () => {
        useAppStore.setState({
          activeView: 'chat',
          recoveryQueue: makeQueue([
            makeCheckpoint('cmd-live-1', sid, 'Live external write requires reconciliation'),
          ]),
        })
      })
      const liveShell = await mountNode(
        <AppShell macOverride={false}>
          <div>body</div>
        </AppShell>,
      )
      const liveBanner = liveShell.querySelector<HTMLElement>('[data-slot="recovery-banner"]')!
      expect(liveBanner).not.toBeNull()
      expect(liveBanner.getAttribute('data-recovery-mode')).toBe('live')
      expect(liveBanner.getAttribute('aria-label')).toBe(locale.recovery.bannerTitleLive)
      expect(liveBanner.textContent).toContain(locale.recovery.bannerTitleLive)
      expect(liveBanner.textContent).toContain(locale.recovery.bannerUnknownWriteLive)
      expect(liveBanner.textContent).toContain(locale.needsYou.liveExternalWriteReconciliationSummary)
      expect(RESTART_WORD_RE.test(liveBanner.textContent ?? '')).toBe(false)
      expect(liveBanner.textContent).not.toContain('Live external write requires reconciliation')

      // 2. Restart entry + Separate approval required + Local projection
      await act(async () => {
        useAppStore.setState({
          recoveryQueue: makeQueue([
            makeCheckpoint('cmd-restart-1', sid, 'External write requires reconciliation'),
            makeCheckpoint('cmd-sep-1', sid, 'Separate approval required', {
              has_unknown_external_write: false,
              has_pending_human_approval: true,
              disposition: {
                kind: 'pending_human_approval_review',
                reasons: ['pending_human_approval'],
              },
            }),
            makeCheckpoint('cmd-local-1', sid, 'Local projection', {
              has_unknown_external_write: false,
              idempotent_safe: true,
              status: 'halted',
              disposition: {
                kind: 'halted_max_attempts',
                attempts: 3,
                max_attempts: 3,
              },
            }),
          ]),
        })
      })
      const restartBanner = liveShell.querySelector<HTMLElement>('[data-slot="recovery-banner"]')!
      expect(restartBanner.getAttribute('data-recovery-mode')).toBe('restart')
      expect(restartBanner.textContent).toContain(locale.recovery.bannerTitle)
      expect(restartBanner.textContent).toContain(locale.recovery.bannerUnknownWrite)
      expect(restartBanner.textContent).toContain(locale.needsYou.externalWriteReconciliationSummary)
      expect(restartBanner.textContent).toContain(locale.needsYou.separateApprovalRequiredSummary)
      expect(restartBanner.textContent).toContain(locale.needsYou.localProjectionSummary)
      if (lang === 'zh-CN') {
        expect(restartBanner.textContent).not.toContain('External write requires reconciliation')
        expect(restartBanner.textContent).not.toContain('Separate approval required')
        expect(restartBanner.textContent).not.toContain('Local projection')
      }
    },
  )

  it('NeedsYouView distinguishes live non-restart (0 重启/restart) vs restart cards and localizes all 4 backend summaries in zh-CN', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    vi.spyOn(useAppStore.getState(), 'refreshNeedsYou').mockResolvedValue(undefined)
    const st = useAppStore.getState()
    const sid =
      st.sessions.find((s) => s.workspace.kind !== 'unbound')?.session_id ??
      st.activeSessionId!

    const liveCp = makeCheckpoint('cmd-ny-live', sid, 'Live external write requires reconciliation')
    const restartCp = makeCheckpoint('cmd-ny-restart', sid, 'External write requires reconciliation')
    const sepCp = makeCheckpoint('cmd-ny-sep', sid, 'Separate approval required', {
      has_unknown_external_write: false,
      has_pending_human_approval: true,
      disposition: {
        kind: 'pending_human_approval_review',
        reasons: ['pending_human_approval'],
      },
    })
    const localCp = makeCheckpoint('cmd-ny-local', sid, 'Local projection', {
      has_unknown_external_write: false,
      idempotent_safe: true,
      status: 'halted',
      disposition: {
        kind: 'halted_max_attempts',
        attempts: 3,
        max_attempts: 3,
      },
    })

    await act(async () => {
      useAppStore.setState({
        needsYouEntries: [
          makeNeedsYouRecoveryEntry('ny-live', liveCp),
          makeNeedsYouRecoveryEntry('ny-restart', restartCp),
          makeNeedsYouRecoveryEntry('ny-sep', sepCp),
          makeNeedsYouRecoveryEntry('ny-local', localCp),
        ],
      })
    })

    const el = await mountNode(<NeedsYouView />)

    const liveCard = el.querySelector<HTMLElement>('[data-needs-you-card="ny-live"]')!
    expect(liveCard).not.toBeNull()
    expect(liveCard.querySelector('[data-recovery-mode="live"]')).not.toBeNull()
    expect(liveCard.textContent).toContain(zhCnLocale.needsYou.liveExternalWriteReconciliationSummary)
    expect(liveCard.textContent).toContain(zhCnLocale.recovery.bannerUnknownWriteLive)
    expect(RESTART_WORD_RE.test(liveCard.textContent ?? '')).toBe(false)
    expect(liveCard.textContent).not.toContain('Live external write requires reconciliation')

    const restartCard = el.querySelector<HTMLElement>('[data-needs-you-card="ny-restart"]')!
    expect(restartCard.querySelector('[data-recovery-mode="restart"]')).not.toBeNull()
    expect(restartCard.textContent).toContain(zhCnLocale.needsYou.externalWriteReconciliationSummary)
    expect(restartCard.textContent).toContain(zhCnLocale.recovery.bannerUnknownWrite)
    expect(restartCard.textContent).not.toContain('External write requires reconciliation')

    const sepCard = el.querySelector<HTMLElement>('[data-needs-you-card="ny-sep"]')!
    expect(sepCard.textContent).toContain(zhCnLocale.needsYou.separateApprovalRequiredSummary)
    expect(sepCard.textContent).not.toContain('Separate approval required')

    const localCard = el.querySelector<HTMLElement>('[data-needs-you-card="ny-local"]')!
    expect(localCard.textContent).toContain(zhCnLocale.needsYou.localProjectionSummary)
    expect(localCard.textContent).not.toContain('Local projection')
  })
})

describe('INV-V49-SEC3-08: store.ts refreshes recoveryQueue on turn settlement ONLY when non-empty (0 calls when empty)', () => {
  it('calls refreshRecoveryCheckpoints(false) on turn_completed, turn_cancelled, and non-unknown turn_failed when recoveryQueue has entries, and 0 calls when empty', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const botId = useAppStore.getState().bots[0]!.bot_id
    const refreshSpy = vi
      .spyOn(useAppStore.getState(), 'refreshRecoveryCheckpoints')
      .mockResolvedValue(null)
    vi.spyOn(useAppStore.getState(), 'refreshSessionSnapshot').mockResolvedValue(null)
    vi.spyOn(useAppStore.getState(), 'refreshAskWizards').mockResolvedValue([])
    vi.spyOn(useAppStore.getState(), 'refreshNeedsYou').mockResolvedValue(undefined)

    let seq = 10
    const startTurn = (turnId: string) => {
      seq += 1
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: turnId,
        bot_id: botId,
        attempt_epoch: 1,
        backend_id: 'codex',
        model_id: 'gpt-5',
        seq,
        timestamp_ms: 1765700000000 + seq * 100,
      })
    }

    // 1. Empty recoveryQueue (entries: []) -> 0 calls on turn_completed, turn_cancelled, non-unknown turn_failed
    await act(async () => {
      useAppStore.setState({ recoveryQueue: makeQueue([]) })
    })
    refreshSpy.mockClear()

    await act(async () => {
      startTurn('turn-empty-complete')
      seq += 1
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sid,
        turn_id: 'turn-empty-complete',
        bot_id: botId,
        attempt_epoch: 1,
        seq,
        committed_seq: 99,
        active_generation_ms: 100,
        output_tokens: 10,
        live_tok_per_sec: null,
      })
      startTurn('turn-empty-cancel')
      seq += 1
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_cancelled',
        session_id: sid,
        turn_id: 'turn-empty-cancel',
        bot_id: botId,
        attempt_epoch: 1,
        seq,
        cleanup: 'confirmed',
      })
      startTurn('turn-empty-fail')
      seq += 1
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed',
        session_id: sid,
        turn_id: 'turn-empty-fail',
        bot_id: botId,
        attempt_epoch: 1,
        seq,
        failure: 'chain_exhausted',
        error: {
          code: 'internal',
          message: 'The turn could not be completed.',
          retryable: false,
          recovery_action: { kind: 'none' },
        },
        per_slot_reasons: [],
      })
    })
    expect(refreshSpy).toHaveBeenCalledTimes(0)

    // 2. Null recoveryQueue -> still 0 calls on non-unknown events, but 1 call on unknown_side_effect_in_flight
    await act(async () => {
      useAppStore.setState({ recoveryQueue: null })
    })
    refreshSpy.mockClear()

    await act(async () => {
      startTurn('turn-null-complete')
      seq += 1
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sid,
        turn_id: 'turn-null-complete',
        bot_id: botId,
        attempt_epoch: 1,
        seq,
        committed_seq: 100,
        active_generation_ms: 100,
        output_tokens: 10,
        live_tok_per_sec: null,
      })
      startTurn('turn-null-unknown')
      seq += 1
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed',
        session_id: sid,
        turn_id: 'turn-null-unknown',
        bot_id: botId,
        attempt_epoch: 1,
        seq,
        failure: 'unknown_side_effect_in_flight',
        error: {
          code: 'unknown_side_effect_in_flight',
          message: 'Unknown side effect',
          retryable: false,
          recovery_action: {
            kind: 'inspect_unknown_side_effect',
            session_id: sid,
            turn_id: 'turn-null-unknown',
          },
        },
        per_slot_reasons: [],
      })
    })
    expect(refreshSpy).toHaveBeenCalledTimes(1)
    expect(refreshSpy).toHaveBeenCalledWith(false)

    // 3. Non-empty recoveryQueue -> 1 call each on turn_completed, turn_cancelled, and non-unknown turn_failed
    await act(async () => {
      useAppStore.setState({
        recoveryQueue: makeQueue([
          makeCheckpoint('cmd-stale-live', sid, 'Live external write requires reconciliation'),
        ]),
      })
    })
    refreshSpy.mockClear()

    await act(async () => {
      startTurn('turn-nonempty-complete')
      seq += 1
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sid,
        turn_id: 'turn-nonempty-complete',
        bot_id: botId,
        attempt_epoch: 1,
        seq,
        committed_seq: 101,
        active_generation_ms: 100,
        output_tokens: 10,
        live_tok_per_sec: null,
      })
    })
    expect(refreshSpy).toHaveBeenCalledTimes(1)
    expect(refreshSpy).toHaveBeenLastCalledWith(false)

    await act(async () => {
      startTurn('turn-nonempty-cancel')
      seq += 1
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_cancelled',
        session_id: sid,
        turn_id: 'turn-nonempty-cancel',
        bot_id: botId,
        attempt_epoch: 1,
        seq,
        cleanup: 'confirmed',
      })
    })
    expect(refreshSpy).toHaveBeenCalledTimes(2)
    expect(refreshSpy).toHaveBeenLastCalledWith(false)

    await act(async () => {
      startTurn('turn-nonempty-fail')
      seq += 1
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed',
        session_id: sid,
        turn_id: 'turn-nonempty-fail',
        bot_id: botId,
        attempt_epoch: 1,
        seq,
        failure: 'chain_exhausted',
        error: {
          code: 'stale_attempt_epoch',
          message: 'StaleAttemptEpoch',
          retryable: true,
          recovery_action: { kind: 'none' },
        },
        per_slot_reasons: [],
      })
    })
    expect(refreshSpy).toHaveBeenCalledTimes(3)
    expect(refreshSpy).toHaveBeenLastCalledWith(false)
  })
})

describe('INV-V49-SEC3B-01..02: Stale recovery card auto-refresh on AppShell & NeedsYouView', () => {
  const STALE_CODES = ['conflict', 'not_found', 'stale_attempt_epoch', 'unauthorized'] as const

  function makeStaleError(code: (typeof STALE_CODES)[number] | 'user_cancelled') {
    return new ProtocolErrorException({
      code,
      message: code === 'user_cancelled' ? 'User cancelled' : `Stale error (${code})`,
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }

  function makeTauriClientStub(
    nativeCommandImpl: (req: unknown) => Promise<unknown>,
    onQuery: (op: string) => void,
  ): HexClient {
    return {
      mode: 'tauri',
      query: (async (req: { op: string }) => {
        onQuery(req.op)
        if (req.op === 'list_recovery_checkpoints') {
          return { op: 'recovery_checkpoint_list', queue: makeQueue([]) }
        }
        if (req.op === 'list_needs_you') {
          return { op: 'needs_you_list', entries: [] }
        }
        return demo.query(req as Parameters<HexClient['query']>[0])
      }) as HexClient['query'],
      command: (async (req: Parameters<HexClient['command']>[0]) =>
        demo.command(req)) as HexClient['command'],
      nativeCommand: nativeCommandImpl as HexClient['nativeCommand'],
      pickAndBindWorkspace: () => demo.pickAndBindWorkspace(),
      subscribe: (topic, handlers, options) => demo.subscribe(topic, handlers, options),
      unsubscribe: (subId) => demo.unsubscribe(subId),
      setResyncHandler: (h) => demo.setResyncHandler(h),
      setHostErrorHandler: (h) => demo.setHostErrorHandler(h),
      setHostCommandAckHandler: (h) => demo.setHostCommandAckHandler(h),
      setWorkspaceBoundHandler: (h) => demo.setWorkspaceBoundHandler(h),
      getDaemonInstanceEpoch: () => demo.getDaemonInstanceEpoch(),
      dispose: () => demo.dispose(),
    }
  }

  it('INV-V49-SEC3B-01: AppShell [data-recovery-abandon]/[data-recovery-confirm] across non-Tauri, Tauri resolveNeedsYou, and !entry missing clears busy state, emits localized error toast, and refreshes both list_recovery_checkpoints & list_needs_you', async () => {
    const sid = useAppStore.getState().activeSessionId!

    // 1. Non-Tauri path across all 4 stale codes, exercising both abandon and confirm buttons
    for (let idx = 0; idx < STALE_CODES.length; idx += 1) {
      const code = STALE_CODES[idx]!
      const cp = makeCheckpoint(`cmd-nontauri-${code}`, sid, 'Live external write requires reconciliation')
      const queriedOps: string[] = []
      const origQuery = demo.query.bind(demo)
      const querySpy = vi.spyOn(demo, 'query').mockImplementation((async (req: { op: string }) => {
        queriedOps.push(req.op)
        if (req.op === 'list_recovery_checkpoints') {
          return { op: 'recovery_checkpoint_list', queue: makeQueue([]) }
        }
        if (req.op === 'list_needs_you') {
          return { op: 'needs_you_list', entries: [] }
        }
        return origQuery(req as Parameters<typeof demo.query>[0])
      }) as typeof demo.query)
      const cmdSpy = vi
        .spyOn(demo, 'command')
        .mockRejectedValueOnce(makeStaleError(code))

      await act(async () => {
        useAppStore.setState({
          activeView: 'chat',
          toasts: [],
          resolvingCheckpointKey: null,
          recoveryQueue: makeQueue([cp]),
        })
      })

      const el = await mountNode(
        <AppShell macOverride={false}>
          <div>body</div>
        </AppShell>,
      )
      const selector =
        idx % 2 === 0
          ? `[data-recovery-abandon="${cp.command_id}"]`
          : `[data-recovery-confirm="${cp.command_id}"]`
      const btn = el.querySelector<HTMLButtonElement>(selector)!
      expect(btn).not.toBeNull()

      await act(async () => {
        btn.click()
        await Promise.resolve()
        await Promise.resolve()
      })

      expect(useAppStore.getState().resolvingCheckpointKey).toBeNull()
      const errToasts = useAppStore.getState().toasts.filter((t) => t.tone === 'err')
      expect(errToasts.length, `non-Tauri ${code} error toast`).toBeGreaterThanOrEqual(1)
      expect(errToasts[errToasts.length - 1]!.code).toBe(code)
      expect(queriedOps).toContain('list_recovery_checkpoints')
      expect(queriedOps).toContain('list_needs_you')
      expect(useAppStore.getState().recoveryQueue?.entries).toHaveLength(0)

      querySpy.mockRestore()
      cmdSpy.mockRestore()
    }

    // 2. Tauri resolveNeedsYou path across all 4 stale codes
    for (let idx = 0; idx < STALE_CODES.length; idx += 1) {
      const code = STALE_CODES[idx]!
      const cp = makeCheckpoint(`cmd-tauri-${code}`, sid, 'Live external write requires reconciliation')
      const nyEntry = makeNeedsYouRecoveryEntry(`ny-tauri-${code}`, cp)
      const queriedOps: string[] = []
      const tauriClient = makeTauriClientStub(
        async () => {
          throw makeStaleError(code)
        },
        (op) => queriedOps.push(op),
      )

      await act(async () => {
        useAppStore.setState({
          client: tauriClient,
          activeView: 'chat',
          toasts: [],
          resolvingCheckpointKey: null,
          resolvingNeedsYouId: null,
          recoveryQueue: makeQueue([cp]),
          needsYouEntries: [nyEntry],
        })
      })

      const el = await mountNode(
        <AppShell macOverride={false}>
          <div>body</div>
        </AppShell>,
      )
      const selector =
        idx % 2 === 0
          ? `[data-recovery-abandon="${cp.command_id}"]`
          : `[data-recovery-confirm="${cp.command_id}"]`
      const btn = el.querySelector<HTMLButtonElement>(selector)!
      expect(btn).not.toBeNull()

      await act(async () => {
        btn.click()
        await Promise.resolve()
        await Promise.resolve()
      })

      expect(useAppStore.getState().resolvingCheckpointKey).toBeNull()
      expect(useAppStore.getState().resolvingNeedsYouId).toBeNull()
      const errToasts = useAppStore.getState().toasts.filter((t) => t.tone === 'err')
      expect(errToasts.length, `Tauri resolveNeedsYou ${code} error toast`).toBeGreaterThanOrEqual(1)
      expect(errToasts[errToasts.length - 1]!.code).toBe(code)
      expect(queriedOps).toContain('list_recovery_checkpoints')
      expect(queriedOps).toContain('list_needs_you')
    }

    // 3. Tauri !entry missing authoritative entry path
    const missingCp = makeCheckpoint('cmd-tauri-missing', sid, 'Live external write requires reconciliation')
    const missingOps: string[] = []
    const tauriMissingClient = makeTauriClientStub(
      async () => ({ op: 'needs_you_resolved' }),
      (op) => missingOps.push(op),
    )

    await act(async () => {
      useAppStore.setState({
        client: tauriMissingClient,
        activeView: 'chat',
        toasts: [],
        resolvingCheckpointKey: null,
        recoveryQueue: makeQueue([missingCp]),
        needsYouEntries: [],
      })
    })

    const missingEl = await mountNode(
      <AppShell macOverride={false}>
        <div>body</div>
      </AppShell>,
    )
    const abandonMissingBtn = missingEl.querySelector<HTMLButtonElement>(
      `[data-recovery-abandon="${missingCp.command_id}"]`,
    )!
    expect(abandonMissingBtn).not.toBeNull()

    await act(async () => {
      abandonMissingBtn.click()
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(useAppStore.getState().resolvingCheckpointKey).toBeNull()
    const missingErrToasts = useAppStore.getState().toasts.filter((t) => t.tone === 'err')
    expect(missingErrToasts.length).toBeGreaterThanOrEqual(1)
    expect(missingErrToasts[missingErrToasts.length - 1]!.text).toBe(
      zhCnLocale.needsYou.missingAuthoritativeEntry,
    )
    expect(missingOps).toContain('list_recovery_checkpoints')
    expect(missingOps).toContain('list_needs_you')

    // 4. Client switch mid-flight in resolveNeedsYou clears resolvingNeedsYouId before returning 'failed'
    let resolveInFlight!: (v: unknown) => void
    const switchCp = makeCheckpoint('cmd-client-switch', sid, 'Live external write requires reconciliation')
    const switchEntry = makeNeedsYouRecoveryEntry('ny-client-switch', switchCp)
    const switchingClient = makeTauriClientStub(
      () => new Promise((resolve) => { resolveInFlight = resolve }),
      () => {},
    )
    await act(async () => {
      useAppStore.setState({
        client: switchingClient,
        needsYouEntries: [switchEntry],
        resolvingNeedsYouId: null,
      })
    })
    let resultPromise!: Promise<string>
    await act(async () => {
      resultPromise = useAppStore
        .getState()
        .resolveNeedsYou(switchEntry, { kind: 'confirm_recovery', decision: 'abandon', new_command_id: null }, null)
      useAppStore.setState({ client: demo })
      resolveInFlight({ op: 'needs_you_resolved' })
      await resultPromise
    })
    expect(await resultPromise).toBe('failed')
    expect(useAppStore.getState().resolvingNeedsYouId).toBeNull()
  })

  it('INV-V49-SEC3B-02: NeedsYouView stale recovery card refreshes both queues on conflict/unauthorized and stays 100% silent on user_cancelled (INV-D80-06)', async () => {
    const sid = useAppStore.getState().activeSessionId!

    // 1. Stale conflict & unauthorized in NeedsYouView emit error toast and refresh both queues
    for (const code of ['conflict', 'unauthorized'] as const) {
      const cp = makeCheckpoint(`cmd-nyview-${code}`, sid, 'Live external write requires reconciliation')
      const entry = makeNeedsYouRecoveryEntry(`ny-view-${code}`, cp)
      const queriedOps: string[] = []
      let settled = false
      const tauriClient = makeTauriClientStub(
        async () => {
          settled = true
          throw makeStaleError(code)
        },
        (op) => queriedOps.push(op),
      )
      const origTauriQuery = tauriClient.query
      tauriClient.query = (async (req: { op: string }) => {
        if (req.op === 'list_needs_you' && !settled) {
          queriedOps.push(req.op)
          return { op: 'needs_you_list', entries: [entry] }
        }
        return origTauriQuery(req as Parameters<HexClient['query']>[0])
      }) as HexClient['query']

      await act(async () => {
        useAppStore.setState({
          client: tauriClient,
          toasts: [],
          resolvingNeedsYouId: null,
          recoveryQueue: makeQueue([cp]),
          needsYouEntries: [entry],
        })
      })

      const el = await mountNode(<NeedsYouView />)
      // Clear initial mount refreshNeedsYou call so we assert post-error refresh
      queriedOps.length = 0

      const confirmBtn = el.querySelector<HTMLButtonElement>(
        `[data-needs-you-recovery-confirm="${entry.item_id}"]`,
      )!
      expect(confirmBtn).not.toBeNull()

      await act(async () => {
        confirmBtn.click()
        await Promise.resolve()
        await Promise.resolve()
      })

      expect(useAppStore.getState().resolvingNeedsYouId).toBeNull()
      const errToasts = useAppStore.getState().toasts.filter((t) => t.tone === 'err')
      expect(errToasts.length, `NeedsYouView ${code} error toast`).toBeGreaterThanOrEqual(1)
      expect(errToasts[errToasts.length - 1]!.code).toBe(code)
      expect(queriedOps).toContain('list_needs_you')
      expect(queriedOps).toContain('list_recovery_checkpoints')
      expect(useAppStore.getState().needsYouEntries).toHaveLength(0)
    }

    // 2. user_cancelled in NeedsYouView emits 0 red error toasts, clears busy state, and does NOT force stale refresh (INV-D80-06)
    const cancelCp = makeCheckpoint('cmd-nyview-cancel', sid, 'Live external write requires reconciliation')
    const cancelEntry = makeNeedsYouRecoveryEntry('ny-view-cancel', cancelCp)
    const cancelOps: string[] = []
    const tauriCancelClient = makeTauriClientStub(
      async () => {
        throw makeStaleError('user_cancelled')
      },
      (op) => cancelOps.push(op),
    )
    const origCancelQuery = tauriCancelClient.query
    tauriCancelClient.query = (async (req: { op: string }) => {
      if (req.op === 'list_needs_you') {
        cancelOps.push(req.op)
        return { op: 'needs_you_list', entries: [cancelEntry] }
      }
      return origCancelQuery(req as Parameters<HexClient['query']>[0])
    }) as HexClient['query']

    await act(async () => {
      useAppStore.setState({
        client: tauriCancelClient,
        toasts: [],
        resolvingNeedsYouId: null,
        recoveryQueue: makeQueue([cancelCp]),
        needsYouEntries: [cancelEntry],
      })
    })

    const el = await mountNode(<NeedsYouView />)
    cancelOps.length = 0

    const card = el.querySelector<HTMLElement>(`[data-needs-you-card="${cancelEntry.item_id}"]`)!
    const abandonBtn = Array.from(card.querySelectorAll<HTMLButtonElement>('button')).find((b) =>
      b.textContent?.includes(zhCnLocale.recovery.abandon),
    )!
    expect(abandonBtn).not.toBeNull()

    await act(async () => {
      abandonBtn.click()
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(useAppStore.getState().resolvingNeedsYouId).toBeNull()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
    expect(cancelOps).toHaveLength(0)
  })
})
