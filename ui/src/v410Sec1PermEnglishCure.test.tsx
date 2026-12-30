// V410 §1 Regression Suite (INV-V410-SEC1-01..04):
// - INV-V410-SEC1-01: All 10 PolicyDenied variants (+ aliases), ProtectedPathDenied: [redacted],
//   and SchemaRejected: Missing Codex item / native / tool across all 7 locales with 0 English
//   leaks in non-en locales, actionable next-step guidance, and two-line RichToolReceiptCard layout.
// - INV-V410-SEC1-02: All 17 Group C tool receipt / OutcomeUnknown / Native observation / built-in
//   tool / policy-privacy denial / deterministic GuardianReviewMeta risk_note phrases + (+N more)
//   overflow across all 7 locales with 0 English leaks in non-en locales.
// - INV-V410-SEC1-03: Fail-closed zero-leakage adversarial tests across ALL 7 locales (including en)
//   for host paths, sensitive segments, secret prefixes, [redacted], and unknown PolicyDenied /
//   Denied by policy tails.
// - INV-V410-SEC1-04: 7-locale exact key & {{placeholder}} symmetry, 0 FORBIDDEN_RE / jargon hits,
//   and 0 Latin-locale CJK leaks.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it } from 'vitest'
import type { ToolReceiptSummary } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import {
  localizeAssistantRejectionText,
  localizePolicyDeniedDetail,
  localizeToolReceiptSummary,
  matchSystemRejectionMessage,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import { GuardianReviewMeta } from '@/components/chat/GuardianReviewMeta'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { TooltipProvider } from '@/components/ui/tooltip'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

type LocaleCode = 'en' | 'es' | 'fr' | 'ja' | 'pt' | 'zh-CN' | 'zh-TW'

const ALL_LOCALES: Record<LocaleCode, typeof enLocale> = {
  en: enLocale,
  es: esLocale,
  fr: frLocale,
  ja: jaLocale,
  pt: ptLocale,
  'zh-CN': zhCnLocale,
  'zh-TW': zhTwLocale,
}

const NON_EN_LOCALES: LocaleCode[] = ['es', 'fr', 'ja', 'pt', 'zh-CN', 'zh-TW']
const CJK_LOCALES: LocaleCode[] = ['ja', 'zh-CN', 'zh-TW']
const LATIN_LOCALES: LocaleCode[] = ['en', 'es', 'fr', 'pt']

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const JARGON_RE =
  /\b(?:L0|MCP|PrivacyShield|ReadOnlyPlan|Codex|HOME|cwd|0700|IPC|stderr|daemon|worktree|allowlisted)\b|白名单|白名單/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
const LATIN_WORD_RE = /[A-Za-z]{2,}/

const POLICY_DENIED_CASES: Array<{ raw: string; key: keyof typeof enLocale.errors }> = [
  { raw: 'Workspace permission boundary', key: 'policyDeniedWorkspaceBoundary' },
  { raw: 'outside workspace root', key: 'policyDeniedWorkspaceBoundary' },
  { raw: 'Read-only linked workspace', key: 'policyDeniedReadOnlyLinkedWorkspace' },
  { raw: 'read-only linked repo', key: 'policyDeniedReadOnlyLinkedWorkspace' },
  { raw: 'Linked repo is read-only', key: 'policyDeniedReadOnlyLinkedWorkspace' },
  { raw: 'Unverified native action', key: 'policyDeniedUnverifiedNativeAction' },
  { raw: 'Uncorrelated tool result', key: 'policyDeniedUncorrelatedToolResult' },
  { raw: 'Conflicting command scope', key: 'policyDeniedConflictingCommandScope' },
  {
    raw: 'Invalid action or read-only linked workspace',
    key: 'policyDeniedInvalidActionOrReadOnlyLinked',
  },
  {
    raw: 'Invalid scope, escalation or read-only mode',
    key: 'policyDeniedInvalidScopeEscalationOrReadOnly',
  },
  { raw: 'Only workspace reads can be granted', key: 'policyDeniedOnlyWorkspaceReads' },
  { raw: 'Hook denied the request', key: 'policyDeniedHookDenied' },
  { raw: 'Approval expired', key: 'policyDeniedApprovalExpired' },
]

const GROUP_C_PHRASES: Array<{ raw: string; key: keyof typeof enLocale.toolCard }> = [
  { raw: 'Native action failed', key: 'summaryNativeActionFailed' },
  { raw: 'Invalid exit_code', key: 'summaryInvalidExitCode' },
  { raw: 'Execution failed', key: 'summaryExecutionFailed' },
  { raw: 'Exited with code 0', key: 'summaryExitedZero' },
  { raw: 'Read-only reconciliation required', key: 'summaryReconciliationRequired' },
  {
    raw: 'Unverified native turn completion — read-only reconciliation required',
    key: 'summaryUnverifiedTurnCompletion',
  },
  {
    raw: 'Unverified native turn completion - read-only reconciliation required',
    key: 'summaryUnverifiedTurnCompletion',
  },
  {
    raw: 'Unverified native write/command outcome — read-only reconciliation required',
    key: 'summaryUnverifiedWriteOutcome',
  },
  {
    raw: 'Unverified native write/command outcome - read-only reconciliation required',
    key: 'summaryUnverifiedWriteOutcome',
  },
  {
    raw: 'Native process group cleanup unconfirmed — read-only reconciliation required',
    key: 'summaryProcessCleanupUnconfirmed',
  },
  {
    raw: 'Native process group cleanup unconfirmed - read-only reconciliation required',
    key: 'summaryProcessCleanupUnconfirmed',
  },
  { raw: 'Read-only proposal not dispatched', key: 'summaryReadOnlyProposalNotDispatched' },
  { raw: 'This turn already has a plan', key: 'summaryTurnAlreadyHasPlan' },
  { raw: 'Plan submitted for review', key: 'summaryPlanSubmittedForReview' },
  { raw: 'Local look-around completed', key: 'summaryLocalLookAroundCompleted' },
  { raw: 'Denied by read-only autonomy policy (L0)', key: 'summaryDeniedReadOnlyAutonomy' },
  {
    raw: "Denied by read-only autonomy policy (L0): 'mcp:internal-tool'",
    key: 'summaryDeniedReadOnlyAutonomy',
  },
  {
    raw: 'Denied by workspace privacy/containment policy',
    key: 'summaryDeniedWorkspacePrivacy',
  },
  {
    raw: 'Command denied by workspace privacy policy',
    key: 'summaryCommandDeniedWorkspacePrivacy',
  },
  { raw: 'Replacement denied by PrivacyShield', key: 'summaryReplacementDeniedPrivacy' },
  {
    raw: 'Workspace privacy changed before execution',
    key: 'summaryWorkspacePrivacyChanged',
  },
  {
    raw: 'Denied: global policy changes require human confirmation in Settings UI',
    key: 'summaryDeniedRequiresSettingsConfirmation',
  },
  {
    raw: 'Denied: auto_rotate requires human confirmation in Settings UI',
    key: 'summaryDeniedRequiresSettingsConfirmation',
  },
  {
    raw: 'Denied: clean_slate requires human confirmation in Settings UI',
    key: 'summaryDeniedRequiresSettingsConfirmation',
  },
  {
    raw: 'Denied: privileged policy mutation requires human confirmation in Settings UI',
    key: 'summaryDeniedRequiresSettingsConfirmation',
  },
  {
    raw: 'Denied: mcp_invoke requires a bound workspace',
    key: 'summaryDeniedMcpRequiresWorkspace',
  },
]

const GUARDIAN_RISK_NOTE_CASES: Array<{ raw: string; key: keyof typeof enLocale.toolCard }> = [
  { raw: 'Unknown native action', key: 'guardianNoteUnknownNativeAction' },
  { raw: 'workspace file patch requires human approval', key: 'guardianNoteFilePatchApproval' },
  { raw: 'managed background process requires approval', key: 'guardianNoteBackgroundProcApproval' },
  { raw: 'mutations forbidden in ReadOnlyPlan', key: 'guardianNotePlanModeMutation' },
  { raw: 'shell execution forbidden in ReadOnlyPlan', key: 'guardianNotePlanModeShell' },
  { raw: 'ReadOnlyPlan denies exec', key: 'guardianNotePlanModeExec' },
  {
    raw: 'reused approved session grant for workspace write',
    key: 'guardianNoteReusedSessionGrantWrite',
  },
  {
    raw: 'allowlisted read-only or full-autonomy workspace command',
    key: 'guardianNoteAllowedWorkspaceCommand',
  },
  {
    raw: 'mcp_invoke requires a bound workspace and sufficient permissions',
    key: 'guardianNoteMcpRequiresWorkspace',
  },
  { raw: 'mcp tool requires human host approval', key: 'guardianNoteMcpHostApproval' },
  { raw: 'mcp tool requires scoped approval', key: 'guardianNoteMcpScopedApproval' },
  { raw: 'requires host approval receipt', key: 'guardianNoteRequiresHostReceipt' },
  { raw: 'target escapes authorized workspace', key: 'guardianNoteTargetEscapesWorkspace' },
  { raw: 'read-only built-in tool in workspace', key: 'guardianNoteReadOnlyBuiltin' },
  { raw: 'safe read-only or local test command', key: 'guardianNoteSafeReadOrTest' },
  { raw: 'empty or invalid tool invocation', key: 'guardianNoteInvalidInvocation' },
  { raw: 'full autonomy workspace', key: 'guardianNoteFullAutonomyWorkspace' },
  { raw: 'credential path', key: 'guardianNoteCredentialPath' },
  { raw: 'privilege command', key: 'guardianNotePrivilegeCommand' },
  { raw: 'destructive command', key: 'guardianNoteDestructiveCommand' },
  { raw: 'path traversal or system path', key: 'guardianNotePathTraversalOrSystem' },
  { raw: 'parent turn cancelled before guardian review', key: 'guardianNoteCancelledBeforeReview' },
  { raw: 'parent turn cancelled during guardian review', key: 'guardianNoteCancelledDuringReview' },
  { raw: 'guardian unavailable or timed out', key: 'guardianNoteUnavailableOrTimedOut' },
  { raw: 'guardian exceeded 400ms timeout', key: 'guardianNoteTimeout' },
  { raw: 'Guardian 400ms timeout; fail-closed to human review', key: 'guardianNoteTimeout' },
  { raw: 'guardian reply malformed or oversized', key: 'guardianNoteMalformedReply' },
  { raw: 'approval review', key: 'guardianNoteApprovalReview' },
]

const NEW_ERROR_KEYS: Array<keyof typeof enLocale.errors> = [
  'policyDeniedWorkspaceBoundary',
  'policyDeniedReadOnlyLinkedWorkspace',
  'policyDeniedUnverifiedNativeAction',
  'policyDeniedUncorrelatedToolResult',
  'policyDeniedConflictingCommandScope',
  'policyDeniedInvalidActionOrReadOnlyLinked',
  'policyDeniedInvalidScopeEscalationOrReadOnly',
  'policyDeniedOnlyWorkspaceReads',
  'policyDeniedHookDenied',
  'policyDeniedApprovalExpired',
]

const NEW_TOOLCARD_KEYS: Array<keyof typeof enLocale.toolCard> = [
  'morePathsCount',
  'actionEditFile',
  'actionReadFile',
  'actionListFiles',
  'actionSearchFiles',
  'actionBackgroundProcess',
  'actionProposePlan',
  'actionLookAround',
  'actionExternalTool',
  'actionNativeOperation',
  'summaryNativeActionFailed',
  'summaryInvalidExitCode',
  'summaryExecutionFailed',
  'summaryCommandTimedOut',
  'summaryExitedZero',
  'summaryExitedCode',
  'summaryReconciliationRequired',
  'summaryUnverifiedTurnCompletion',
  'summaryUnverifiedWriteOutcome',
  'summaryProcessCleanupUnconfirmed',
  'summaryNativeObservation',
  'observationPhaseStarted',
  'observationPhaseUpdated',
  'observationPhaseCompleted',
  'observationPhaseFailed',
  'observationPhaseUnknown',
  'summaryToolApproved',
  'summaryToolApprovedSession',
  'summaryToolDenied',
  'summaryReadOnlyProposalNotDispatched',
  'summaryTurnAlreadyHasPlan',
  'summaryPlanSubmittedForReview',
  'summaryLocalLookAroundCompleted',
  'summaryDeniedReadOnlyAutonomy',
  'summaryDeniedWorkspacePrivacy',
  'summaryCommandDeniedWorkspacePrivacy',
  'summaryReplacementDeniedPrivacy',
  'summaryWorkspacePrivacyChanged',
  'summaryDeniedRequiresSettingsConfirmation',
  'summaryDeniedMcpRequiresWorkspace',
  'guardianNoteUnknownNativeAction',
  'guardianNoteFilePatchApproval',
  'guardianNoteBackgroundProcApproval',
  'guardianNotePlanModeMutation',
  'guardianNotePlanModeShell',
  'guardianNotePlanModeExec',
  'guardianNoteReusedSessionGrantWrite',
  'guardianNoteAllowedWorkspaceCommand',
  'guardianNoteMcpRequiresWorkspace',
  'guardianNoteMcpHostApproval',
  'guardianNoteMcpScopedApproval',
  'guardianNoteRequiresHostReceipt',
  'guardianNoteTargetEscapesWorkspace',
  'guardianNoteReadOnlyBuiltin',
  'guardianNoteSafeReadOrTest',
  'guardianNoteInvalidInvocation',
  'guardianNoteFullAutonomyWorkspace',
  'guardianNoteCredentialPath',
  'guardianNotePrivilegeCommand',
  'guardianNoteDestructiveCommand',
  'guardianNotePathTraversalOrSystem',
  'guardianNoteCancelledBeforeReview',
  'guardianNoteCancelledDuringReview',
  'guardianNoteUnavailableOrTimedOut',
  'guardianNoteTimeout',
  'guardianNoteMalformedReply',
  'guardianNoteApprovalReview',
]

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

function flattenKeys(obj: Record<string, unknown>, prefix = '', out = new Map<string, string>()): Map<string, string> {
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      flattenKeys(v as Record<string, unknown>, key, out)
    } else if (typeof v === 'string') {
      out.set(key, v)
    }
  }
  return out
}

function extractPlaceholders(value: string): string[] {
  return [...value.matchAll(/\{\{\s*([\w.-]+)\s*\}\}/g)].map((m) => m[1]).sort()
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
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
  })
})

describe('V410 §1 Perm/Receipt English Leak Cure (INV-V410-SEC1-01..04)', () => {
  it('INV-V410-SEC1-01: localizes all 10 PolicyDenied variants, ProtectedPathDenied [redacted], and SchemaRejected generic targets across 7 locales and renders title/reason on distinct lines', async () => {
    for (const lang of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      const loc = ALL_LOCALES[lang]

      for (const tc of POLICY_DENIED_CASES) {
        const expectedReason = loc.errors[tc.key]
        const direct = localizePolicyDeniedDetail(tc.raw)
        expect(direct, `${lang} direct "${tc.raw}"`).toBe(expectedReason)
        expect(direct, `${lang} distinct from generic hint`).not.toBe(loc.errors.policyDeniedHint)

        const matched = matchSystemRejectionMessage(`PolicyDenied: ${tc.raw}`)
        expect(matched, `${lang} match "${tc.raw}"`).not.toBeNull()
        expect(matched!.title).toBe(loc.errors.policyDeniedTitle)
        expect(matched!.reason).toBe(expectedReason)

        const receiptText = localizeToolReceiptSummary(`PolicyDenied: ${tc.raw}`, {
          toolName: 'native_permission_denied',
          failed: true,
        })
        expect(receiptText).toContain(loc.errors.policyDeniedTitle)
        expect(receiptText).toContain(expectedReason)

        const assistantText = localizeAssistantRejectionText(`PolicyDenied: ${tc.raw}`)
        expect(assistantText).toBe(`${loc.errors.policyDeniedTitle} ${expectedReason}`)

        const structured = parseStructuredChatError({
          code: 'policy_hard_refusal',
          message: `native_permission_denied: PolicyDenied: ${tc.raw}`,
        })
        expect(structured.title).toBe(loc.errors.policyDeniedTitle)
        expect(structured.reason).toBe(expectedReason)

        if (lang !== 'en') {
          expect(expectedReason).not.toContain(tc.raw)
          if (CJK_LOCALES.includes(lang)) {
            expect(LATIN_WORD_RE.test(expectedReason), `${lang} Latin leak: ${expectedReason}`).toBe(
              false,
            )
          }
        }
      }

      // ProtectedPathDenied: [redacted] / redacted / empty -> generic title with 0 interpolation
      for (const raw of [
        'ProtectedPathDenied: [redacted]',
        'ProtectedPathDenied: redacted',
        'ProtectedPathDenied: ',
      ]) {
        const matched = matchSystemRejectionMessage(raw)
        expect(matched, `${lang} ${raw}`).not.toBeNull()
        expect(matched!.title).toBe(loc.errors.protectedPathDeniedGenericTitle)
        expect(matched!.reason).toBe(loc.errors.protectedPathDeniedHint)
        expect(`${matched!.title} ${matched!.reason}`).not.toMatch(/\[?redacted\]?/i)
      }

      // SchemaRejected: Missing Codex item / native / tool / missing / unknown / empty -> generic title
      for (const raw of [
        'SchemaRejected: Missing Codex item',
        'SchemaRejected: missing codex item',
        'SchemaRejected: native',
        'SchemaRejected: tool',
        'SchemaRejected: missing',
        'SchemaRejected: unknown',
        'SchemaRejected: ',
        'SchemaRejected: Invalid request payload',
      ]) {
        const matched = matchSystemRejectionMessage(raw)
        expect(matched, `${lang} ${raw}`).not.toBeNull()
        expect(matched!.title).toBe(loc.errors.schemaRejectedGenericTitle)
        expect(matched!.reason).toBe(loc.errors.schemaRejectedHint)
        if (lang !== 'en') {
          expect(matched!.title).not.toMatch(/\b(?:Missing|Codex|native|tool|unknown|Invalid)\b/i)
        } else {
          expect(matched!.title).not.toMatch(/\b(?:Missing|Codex|native|unknown|Invalid)\b|for\s+tool\b/i)
        }
      }
    }

    // Exact mandated zh-CN copy + RichToolReceiptCard two-line layout & collapsed technical details
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    expect(zhCnLocale.errors.policyDeniedWorkspaceBoundary).toBe(
      '该操作请求访问当前工作区之外的路径、未绑定工作区，或超出了当前权限档位允许的写入/命令边界。请确认已绑定目标工作区，并将权限档位调整为「受控审批」或「工作区自动」后重试。',
    )

    const receipt: ToolReceiptSummary = {
      call_id: 'call-v410-pd-1',
      tool_name: 'native_permission_denied',
      tier: 'write_or_command_card',
      status: 'failed',
      summary: 'PolicyDenied: Workspace permission boundary',
      affected_target: null,
    }
    const el = await mountNode(
      <RichToolReceiptCard receipt={receipt} turnId="turn-v410" sessionId="sess-v410" forcedExpanded />,
    )
    const titleEl = el.querySelector('[data-tool-system-rejection-title]')!
    const reasonEl = el.querySelector('[data-tool-system-rejection-reason]')!
    expect(titleEl).not.toBeNull()
    expect(reasonEl).not.toBeNull()
    expect(titleEl).not.toBe(reasonEl)
    expect(titleEl.className).toContain('font-medium')
    expect(titleEl.className).toContain('text-ink')
    expect(reasonEl.className).toContain('text-ink-2')
    expect(titleEl.textContent).toBe(zhCnLocale.errors.policyDeniedTitle)
    expect(reasonEl.textContent).toBe(zhCnLocale.errors.policyDeniedWorkspaceBoundary)
    expect(el.textContent).not.toContain('Workspace permission boundary')
    expect(LATIN_WORD_RE.test(el.textContent ?? '')).toBe(false)
    expect(el.querySelector('[data-slot="tool-technical-details"]')).toBeNull()
  })

  it('INV-V410-SEC1-02: localizes all 17 Group C phrases, GuardianReviewMeta risk notes, and (+N more) overflow with 0 English leaks in non-en locales', async () => {
    for (const lang of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      const loc = ALL_LOCALES[lang]

      for (const tc of GROUP_C_PHRASES) {
        const out = localizeToolReceiptSummary(tc.raw, { failed: true })
        expect(out, `${lang} Group C "${tc.raw}"`).toBe(loc.toolCard[tc.key])
        if (lang !== 'en') {
          expect(out).not.toBe(tc.raw)
          if (CJK_LOCALES.includes(lang)) {
            expect(LATIN_WORD_RE.test(out), `${lang} Latin leak for "${tc.raw}": ${out}`).toBe(false)
          }
        }
      }

      // Parameterized timeout & exit code
      const timeoutOut = localizeToolReceiptSummary('Command timed out after 15000ms', {
        failed: true,
      })
      expect(timeoutOut).toBe(
        loc.toolCard.summaryCommandTimedOut.replace('{{ms}}', '15000'),
      )
      const exitCodeOut = localizeToolReceiptSummary('Exited with code 2', { failed: true })
      expect(exitCodeOut).toBe(loc.toolCard.summaryExitedCode.replace('{{code}}', '2'))
      if (CJK_LOCALES.includes(lang)) {
        expect(LATIN_WORD_RE.test(timeoutOut)).toBe(false)
        expect(LATIN_WORD_RE.test(exitCodeOut)).toBe(false)
      }

      // Native observation phases
      for (const [phase, phaseKey] of [
        ['Started', 'observationPhaseStarted'],
        ['Updated', 'observationPhaseUpdated'],
        ['Completed', 'observationPhaseCompleted'],
        ['Failed', 'observationPhaseFailed'],
        ['UnexpectedPhase', 'observationPhaseUnknown'],
      ] as const) {
        const obsOut = localizeToolReceiptSummary(
          `Native observation: ${phase}. No verified effect receipt.`,
        )
        const expected = loc.toolCard.summaryNativeObservation.replace(
          '{{phase}}',
          loc.toolCard[phaseKey],
        )
        expect(obsOut, `${lang} obs ${phase}`).toBe(expected)
        if (CJK_LOCALES.includes(lang)) {
          expect(LATIN_WORD_RE.test(obsOut), `${lang} obs leak: ${obsOut}`).toBe(false)
        }
      }

      // Built-in tool receipts ({tool_name} approved / approved (session) / (denied) / denied)
      const approvedOnce = localizeToolReceiptSummary('native_write approved')
      expect(approvedOnce).toBe(
        loc.toolCard.summaryToolApproved.replace('{{tool}}', loc.toolCard.actionWriteFile),
      )
      const approvedSession = localizeToolReceiptSummary('native_command approved (session)')
      expect(approvedSession).toBe(
        loc.toolCard.summaryToolApprovedSession.replace('{{tool}}', loc.toolCard.actionRunCommand),
      )
      const deniedParen = localizeToolReceiptSummary('mcp_invoke (denied)')
      expect(deniedParen).toBe(
        loc.toolCard.summaryToolDenied.replace('{{tool}}', loc.toolCard.actionExternalTool),
      )
      const deniedPlain = localizeToolReceiptSummary('run_shell denied')
      expect(deniedPlain).toBe(
        loc.toolCard.summaryToolDenied.replace('{{tool}}', loc.toolCard.actionRunCommand),
      )
      if (CJK_LOCALES.includes(lang)) {
        for (const s of [approvedOnce, approvedSession, deniedParen, deniedPlain]) {
          expect(LATIN_WORD_RE.test(s), `${lang} tool receipt leak: ${s}`).toBe(false)
        }
      }

      // Denied by policy: <known>
      const deniedByPolicyWs = localizeToolReceiptSummary(
        'Denied by policy: Workspace permission boundary',
        { failed: true },
      )
      expect(deniedByPolicyWs).toBe(
        `${loc.errors.policyDeniedTitle} ${loc.errors.policyDeniedWorkspaceBoundary}`,
      )
      const deniedByPolicyPlan = localizeToolReceiptSummary(
        'Denied by policy: mutations forbidden in ReadOnlyPlan',
        { failed: true },
      )
      expect(deniedByPolicyPlan).toBe(
        `${loc.errors.policyDeniedTitle} ${loc.toolCard.guardianNotePlanModeMutation}`,
      )

      // All deterministic + fail-closed GuardianReviewMeta risk_note literals
      for (const tc of GUARDIAN_RISK_NOTE_CASES) {
        const out = localizeToolReceiptSummary(tc.raw)
        expect(out, `${lang} guardian note "${tc.raw}"`).toBe(loc.toolCard[tc.key])
        if (CJK_LOCALES.includes(lang)) {
          expect(LATIN_WORD_RE.test(out), `${lang} guardian leak "${tc.raw}": ${out}`).toBe(false)
        }
      }
    }

    // GuardianReviewMeta DOM rendering in zh-CN
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const guardianEl = await mountNode(
      <div>
        <GuardianReviewMeta
          source="deterministic_rule"
          verdict="escalate_needs_you"
          riskNote="workspace file patch requires human approval"
        />
        <GuardianReviewMeta
          source="deterministic_rule"
          verdict="deny_policy"
          riskNote="mutations forbidden in ReadOnlyPlan"
        />
        <GuardianReviewMeta
          source="fail_closed_fallback"
          verdict="escalate_needs_you"
          riskNote="guardian exceeded 400ms timeout"
        />
      </div>,
    )
    const noteTexts = Array.from(guardianEl.querySelectorAll('[data-guardian-risk-note]')).map(
      (n) => n.textContent ?? '',
    )
    expect(noteTexts).toEqual([
      zhCnLocale.toolCard.guardianNoteFilePatchApproval,
      zhCnLocale.toolCard.guardianNotePlanModeMutation,
      zhCnLocale.toolCard.guardianNoteTimeout,
    ])
    for (const txt of noteTexts) {
      expect(LATIN_WORD_RE.test(txt), `zh-CN GuardianReviewMeta leak: ${txt}`).toBe(false)
    }

    // RichToolReceiptCard (+N more) overflow across all 7 locales
    const twelvePaths = Array.from({ length: 10 }, (_, idx) => `src/mod_${idx + 1}.ts`)
    const overflowReceipt: ToolReceiptSummary = {
      call_id: 'call-more-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'running',
      summary: 'Native workspace edit',
      affected_target: `${twelvePaths.join(', ')} (+2 more)`,
      payload: {
        kind: 'approval',
        approval_id: 'appr-more-1',
        tool_name: 'native_write',
        target: `${twelvePaths.join(', ')} (+2 more)`,
        tier: 'l2',
        requires_host_approval_receipt: true,
        resolution: null,
      },
    }

    for (const lang of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      const cardEl = await mountNode(
        <RichToolReceiptCard receipt={overflowReceipt} turnId="turn-more" sessionId="sess-more" />,
      )
      const moreText = cardEl.querySelector('[data-approval-paths-more]')?.textContent ?? ''
      expect(moreText, `${lang} (+N more)`).toBe(
        ALL_LOCALES[lang].toolCard.morePathsCount.replace('{{count}}', '2'),
      )
      if (lang !== 'en') {
        expect(moreText).not.toContain('more')
      } else {
        expect(moreText).toBe('(+2 more)')
      }
    }
  })

  it('INV-V410-SEC1-03: enforces fail-closed zero-leakage across ALL 7 locales (including en) for sensitive paths, secrets, and unknown PolicyDenied / Denied by policy tails', async () => {
    const sensitiveProtectedInputs: Array<{ payload: string; forbiddenFragments: string[] }> = [
      {
        payload: 'ProtectedPathDenied: /Users/alice/.env.production',
        forbiddenFragments: ['/Users/alice', 'alice', '.env', 'production'],
      },
      {
        payload: 'ProtectedPathDenied: ~/.ssh/id_rsa',
        forbiddenFragments: ['~/.ssh', '.ssh', 'id_rsa'],
      },
      {
        payload: 'ProtectedPathDenied: /home/bob/.aws/credentials',
        forbiddenFragments: ['/home/bob', 'bob', '.aws', 'credentials'],
      },
      {
        payload: 'ProtectedPathDenied: C:\\Users\\alice\\.env.local',
        forbiddenFragments: ['C:\\Users', 'alice', '.env'],
      },
      {
        payload: 'ProtectedPathDenied: config/id_ed25519',
        forbiddenFragments: ['id_ed25519'],
      },
      {
        payload: 'ProtectedPathDenied: .gnupg/secring.gpg',
        forbiddenFragments: ['.gnupg', 'secring'],
      },
      {
        payload: 'ProtectedPathDenied: .npmrc',
        forbiddenFragments: ['.npmrc'],
      },
      {
        payload: 'ProtectedPathDenied: .netrc',
        forbiddenFragments: ['.netrc'],
      },
      {
        payload: 'ProtectedPathDenied: certs/server.pem',
        forbiddenFragments: ['server.pem', '.pem'],
      },
      {
        payload: 'ProtectedPathDenied: certs/private.key',
        forbiddenFragments: ['private.key', '.key'],
      },
      {
        payload: 'ProtectedPathDenied: sk-live-secret123',
        forbiddenFragments: ['sk-live', 'secret123'],
      },
      {
        payload: 'ProtectedPathDenied: ghp_token999',
        forbiddenFragments: ['ghp_', 'token999'],
      },
      {
        payload: 'ProtectedPathDenied: gho_oauth123',
        forbiddenFragments: ['gho_', 'oauth123'],
      },
      {
        payload: 'ProtectedPathDenied: glpat-gitlab999',
        forbiddenFragments: ['glpat-', 'gitlab999'],
      },
      {
        payload: 'ProtectedPathDenied: xoxb-slack-token-999',
        forbiddenFragments: ['xoxb-', 'slack-token'],
      },
      {
        payload: 'ProtectedPathDenied: AKIAIOSFODNN7EXAMPLE',
        forbiddenFragments: ['AKIA', 'EXAMPLE'],
      },
      {
        payload: 'ProtectedPathDenied: Bearer eyJhbGciOiJIUzI1NiJ9',
        forbiddenFragments: ['Bearer', 'eyJhbGciOiJIUzI1NiJ9'],
      },
      {
        payload: 'ProtectedPathDenied: [redacted]',
        forbiddenFragments: ['[redacted]', 'redacted'],
      },
    ]

    const adversarialPolicyInputs = [
      'PolicyDenied: Internal secret /Users/alice/.env sk-live-999',
      'native_permission_denied: PolicyDenied: Internal secret /Users/alice/.env sk-live-999',
      'Denied by policy: /Users/alice/.env sk-live-999',
      'Denied by policy: ~/.ssh/id_rsa ghp_token999 Bearer eyJhbGciOiJIUzI1NiJ9',
    ]
    const adversarialFragments = [
      'Internal secret',
      '/Users/alice',
      '.env',
      'sk-live-999',
      '~/.ssh',
      'id_rsa',
      'ghp_token999',
      'Bearer',
      'eyJhbGciOiJIUzI1NiJ9',
    ]

    for (const lang of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      const loc = ALL_LOCALES[lang]

      for (const tc of sensitiveProtectedInputs) {
        const sys = matchSystemRejectionMessage(tc.payload)
        expect(sys, `${lang} ${tc.payload}`).not.toBeNull()
        expect(sys!.title).toBe(loc.errors.protectedPathDeniedGenericTitle)
        expect(sys!.reason).toBe(loc.errors.protectedPathDeniedHint)

        const receiptOut = localizeToolReceiptSummary(tc.payload, { failed: true })
        const assistantOut = localizeAssistantRejectionText(tc.payload) ?? ''
        const structured = parseStructuredChatError({
          code: 'policy_hard_refusal',
          message: tc.payload,
        })
        const combined = `${sys!.title} ${sys!.reason} ${receiptOut} ${assistantOut} ${structured.title} ${structured.reason}`
        for (const frag of tc.forbiddenFragments) {
          expect(combined, `${lang} leaked "${frag}" from "${tc.payload}"`).not.toContain(frag)
        }
      }

      for (const raw of adversarialPolicyInputs) {
        const sys = matchSystemRejectionMessage(raw)
        expect(sys, `${lang} ${raw}`).not.toBeNull()
        expect(sys!.title).toBe(loc.errors.policyDeniedTitle)
        expect(sys!.reason).toBe(loc.errors.policyDeniedHint)

        const receiptOut = localizeToolReceiptSummary(raw, {
          toolName: 'native_permission_denied',
          failed: true,
        })
        const assistantOut = localizeAssistantRejectionText(raw) ?? ''
        const structured = parseStructuredChatError({
          code: 'policy_hard_refusal',
          message: raw,
        })
        const combined = `${sys!.title} ${sys!.reason} ${receiptOut} ${assistantOut} ${structured.title} ${structured.reason}`
        for (const frag of adversarialFragments) {
          expect(combined, `${lang} leaked "${frag}" from "${raw}"`).not.toContain(frag)
        }
      }
    }

    // Verify RichToolReceiptCard DOM renders zero sensitive payload even when expanded
    await act(async () => {
      await i18n.changeLanguage('en')
    })
    const cardEl = await mountNode(
      <div>
        <RichToolReceiptCard
          receipt={{
            call_id: 'call-adv-1',
            tool_name: 'native_permission_denied',
            tier: 'write_or_command_card',
            status: 'failed',
            summary: 'PolicyDenied: Internal secret /Users/alice/.env sk-live-999',
            affected_target: null,
          }}
          turnId="t-adv"
          sessionId="s-adv"
          forcedExpanded
        />
        <RichToolReceiptCard
          receipt={{
            call_id: 'call-adv-2',
            tool_name: 'native_write',
            tier: 'write_or_command_card',
            status: 'failed',
            summary: 'ProtectedPathDenied: /Users/alice/.env.production',
            affected_target: null,
          }}
          turnId="t-adv"
          sessionId="s-adv"
          forcedExpanded
        />
      </div>,
    )
    const domText = cardEl.textContent ?? ''
    for (const frag of ['Internal secret', '/Users/alice', '.env', 'sk-live-999']) {
      expect(domText).not.toContain(frag)
    }
  })

  it('INV-V410-SEC1-04: enforces 7-locale exact key & {{placeholder}} symmetry, 0 FORBIDDEN_RE / jargon hits, and 0 Latin-locale CJK leaks', () => {
    const enFlat = flattenKeys(enLocale as unknown as Record<string, unknown>)

    for (const lang of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      const flat = flattenKeys(ALL_LOCALES[lang] as unknown as Record<string, unknown>)
      expect(flat.size, `${lang} key count parity`).toBe(enFlat.size)

      for (const [key, enVal] of enFlat.entries()) {
        const val = flat.get(key)
        expect(val, `${lang}.${key} missing`).toBeTypeOf('string')
        expect(val!.trim().length, `${lang}.${key} non-empty`).toBeGreaterThan(0)
        expect(extractPlaceholders(val!), `${lang}.${key} placeholders`).toEqual(
          extractPlaceholders(enVal),
        )
      }

      // Inspect every new V410 §1 key strictly for FORBIDDEN_RE, technical jargon, and CJK/Latin leaks
      for (const errKey of NEW_ERROR_KEYS) {
        const val = ALL_LOCALES[lang].errors[errKey]
        expect(val.trim().length, `${lang}.errors.${errKey}`).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(val), `${lang}.errors.${errKey} FORBIDDEN_RE: ${val}`).toBe(false)
        expect(JARGON_RE.test(val), `${lang}.errors.${errKey} JARGON_RE: ${val}`).toBe(false)
        if (LATIN_LOCALES.includes(lang)) {
          expect(CJK_RE.test(val), `${lang}.errors.${errKey} CJK leak: ${val}`).toBe(false)
        }
        if (CJK_LOCALES.includes(lang)) {
          const stripped = val.replace(/\{\{[^}]+\}\}/g, '')
          expect(LATIN_WORD_RE.test(stripped), `${lang}.errors.${errKey} Latin leak: ${val}`).toBe(
            false,
          )
        }
      }

      for (const tcKey of NEW_TOOLCARD_KEYS) {
        const val = ALL_LOCALES[lang].toolCard[tcKey]
        expect(val.trim().length, `${lang}.toolCard.${tcKey}`).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(val), `${lang}.toolCard.${tcKey} FORBIDDEN_RE: ${val}`).toBe(false)
        expect(JARGON_RE.test(val), `${lang}.toolCard.${tcKey} JARGON_RE: ${val}`).toBe(false)
        if (LATIN_LOCALES.includes(lang)) {
          expect(CJK_RE.test(val), `${lang}.toolCard.${tcKey} CJK leak: ${val}`).toBe(false)
        }
        if (CJK_LOCALES.includes(lang)) {
          const stripped = val.replace(/\{\{[^}]+\}\}/g, '')
          expect(
            LATIN_WORD_RE.test(stripped),
            `${lang}.toolCard.${tcKey} Latin leak: ${val}`,
          ).toBe(false)
        }
      }
    }

    // Ensure non-en locales are actually localized (not copied verbatim from en)
    for (const lang of NON_EN_LOCALES) {
      for (const errKey of NEW_ERROR_KEYS) {
        expect(ALL_LOCALES[lang].errors[errKey]).not.toBe(enLocale.errors[errKey])
      }
      for (const tcKey of NEW_TOOLCARD_KEYS) {
        expect(ALL_LOCALES[lang].toolCard[tcKey]).not.toBe(enLocale.toolCard[tcKey])
      }
    }
  })
})
