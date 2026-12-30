// V412-UI-FINAL Regression Suite:
// - V411 §11A-3 (INV-V411-SEC11-03..04, INV-V411-SEC11-09..10):
//   1. Strips all 8 exact `handoff.rs` `TurnFailureDiagnostic::new` English boilerplate sentences
//      and closed-set system English sentinels from `rawDetails` across all 7 locales.
//   2. Pure `PolicyHardRefusal` without diagnostic tokens produces `rawDetails === null` and
//      `StructuredErrorCard` renders only `错误码: policy_hard_refusal` with zero English leakage.
//   3. Preserves all machine diagnostic tokens (`[cause=...]`, `native_blocked:*`,
//      `cli_unauthenticated:*`, `workspace_required:*`, `backend_transient:*:*`,
//      `committed_tools:*`, `StaleAttemptEpoch`) verbatim when paired with boilerplate English
//      sentences or `formatWorkspaceModifiedDetailLines`.
//   4. Demo v4.12 version parity: `APP_VERSION === '4.12.0'` matching `ui/package.json` and
//      7-locale parity (3,116 keys, 0 FORBIDDEN_RE, 0 Latin CJK leaks).
// @vitest-environment happy-dom
import { act, type ReactElement } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ErrorCode, ErrorRecoveryAction } from '@hexagon/protocol-ts'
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
import {
  parseStructuredChatError,
  sanitizeTechnicalDetails,
} from '@/lib/formatProtocolError'
import { StructuredErrorCard } from '@/components/chat/StructuredErrorCard'
import { TooltipProvider } from '@/components/ui/tooltip'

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

interface HandoffBoilerplateCase {
  readonly branch: string
  readonly code: ErrorCode
  readonly message: string
  readonly details: string | null
  readonly recoveryAction?: ErrorRecoveryAction
  readonly expectedRawDetails: string | null
}

// Exact 8 branches from `crates/hex-daemon/src/transport/wire/turns/handoff.rs:19-67`
const HANDOFF_EIGHT_BRANCHES: readonly HandoffBoilerplateCase[] = [
  {
    branch: 'BackendBlocked',
    code: 'policy_hard_refusal',
    message: 'This native engine cannot run with the current local login or permissions.',
    details: 'native_blocked:codex',
    recoveryAction: { kind: 'open_permissions_settings' },
    expectedRawDetails: 'native_blocked:codex',
  },
  {
    branch: 'AuthExpired',
    code: 'auth_expired',
    message: 'Sign in to the engine again to continue.',
    details: 'cli_unauthenticated:claude',
    recoveryAction: { kind: 'reauthenticate', backend_id: 'claude' },
    expectedRawDetails: 'cli_unauthenticated:claude',
  },
  {
    branch: 'UnboundWorkspaceMemoryDenied',
    code: 'policy_hard_refusal',
    message: 'Bind a workspace to use this operation.',
    details: 'workspace_required:codex',
    recoveryAction: { kind: 'bind_workspace' },
    expectedRawDetails: 'workspace_required:codex',
  },
  {
    branch: 'BackendUnavailable',
    code: 'backend_unavailable',
    message: 'The engine is temporarily unavailable. Try again or switch engines.',
    details: 'backend_transient:codex:gpt-5.4',
    recoveryAction: { kind: 'switch_backend', session_id: 'sess-v412' },
    expectedRawDetails: 'backend_transient:codex:gpt-5.4',
  },
  {
    branch: 'QuotaExhausted',
    code: 'quota_exhausted',
    message: 'This engine has no remaining quota.',
    details: null,
    expectedRawDetails: null,
  },
  {
    branch: 'StaleAttemptEpoch',
    code: 'stale_attempt_epoch',
    message: 'This turn attempt is no longer current. Check its results before retrying.',
    details: 'StaleAttemptEpoch',
    expectedRawDetails: 'StaleAttemptEpoch',
  },
  {
    branch: 'PolicyHardRefusal',
    code: 'policy_hard_refusal',
    message: 'The current permissions do not allow this operation.',
    details: null,
    expectedRawDetails: null,
  },
  {
    branch: 'DefaultFallback',
    code: 'internal',
    message: 'The turn could not be completed.',
    details: null,
    expectedRawDetails: null,
  },
] as const

function flattenKeys(obj: unknown, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  if (!obj || typeof obj !== 'object') return out
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    const next = prefix ? `${prefix}.${k}` : k
    if (typeof v === 'string') {
      out[next] = v
    } else if (v && typeof v === 'object') {
      Object.assign(out, flattenKeys(v, next))
    }
  }
  return out
}

let container: HTMLDivElement | null = null
let root: Root | null = null

async function mountNode(element: ReactElement): Promise<HTMLDivElement> {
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
    root!.render(<TooltipProvider>{element}</TooltipProvider>)
  })
  return container
}

beforeEach(async () => {
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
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
  vi.restoreAllMocks()
})

describe('V411 §11A-3 (INV-V411-SEC11-03..04 & 09..10): Technical Details Boilerplate Stripping & Token Preservation', () => {
  it('INV-V411-SEC11-03: strips all 8 exact handoff.rs English boilerplate sentences across all 7 locales while preserving machine diagnostic tokens', async () => {
    expect(HANDOFF_EIGHT_BRANCHES).toHaveLength(8)

    for (const locale of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await act(async () => {
        await i18n.changeLanguage(locale)
      })

      for (const tc of HANDOFF_EIGHT_BRANCHES) {
        // 1. Direct sanitizeTechnicalDetails (TurnFailed shape: separate details & message)
        expect(
          sanitizeTechnicalDetails(tc.details, tc.message),
          `${locale} ${tc.branch} sanitize(details, message)`,
        ).toBe(tc.expectedRawDetails)

        // 2. SystemNotice shape where details === message (no diagnostic token)
        expect(
          sanitizeTechnicalDetails(tc.message, tc.message),
          `${locale} ${tc.branch} sanitize(message, message)`,
        ).toBeNull()

        // 3. SystemNotice shape with inline [cause=...] appended to boilerplate sentence
        const inlineWithCause = `${tc.message} [cause=acp_stop:cancelled]`
        expect(
          sanitizeTechnicalDetails(inlineWithCause, inlineWithCause),
          `${locale} ${tc.branch} sanitize(inlineWithCause)`,
        ).toBe('[cause=acp_stop:cancelled]')

        // 4. parseStructuredChatError + expanded StructuredErrorCard DOM
        const model = parseStructuredChatError({
          code: tc.code,
          message: tc.message,
          details: tc.details,
          recovery_action: tc.recoveryAction ?? null,
        })
        expect(model.rawDetails, `${locale} ${tc.branch} model.rawDetails`).toBe(
          tc.expectedRawDetails,
        )
        if (model.rawDetails !== null) {
          expect(model.rawDetails).not.toContain(tc.message)
        }

        const el = await mountNode(<StructuredErrorCard model={model} onAction={() => {}} />)
        const trigger = el.querySelector<HTMLButtonElement>('[data-structured-error-details-trigger]')
        expect(trigger, `${locale} ${tc.branch} details trigger`).not.toBeNull()
        await act(async () => {
          trigger!.click()
        })
        const detailsBox = el.querySelector<HTMLElement>('[data-structured-error-details]')
        expect(detailsBox, `${locale} ${tc.branch} details box`).not.toBeNull()
        expect(
          detailsBox!.textContent,
          `${locale} ${tc.branch} DOM must not leak English boilerplate`,
        ).not.toContain(tc.message)
        expect(detailsBox!.querySelector('[data-inline-error-code]')?.textContent).toContain(tc.code)
        if (tc.expectedRawDetails) {
          expect(detailsBox!.textContent).toContain(tc.expectedRawDetails)
        }
      }
    }
  })

  it('INV-V411-SEC11-04: pure PolicyHardRefusal without diagnostic tokens yields rawDetails === null and renders only 错误码: policy_hard_refusal', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    const copySpy = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: copySpy },
    })

    const pureMessage = 'The current permissions do not allow this operation.'
    for (const input of [
      { code: 'policy_hard_refusal', message: pureMessage, details: null },
      { code: 'policy_hard_refusal', message: pureMessage, details: pureMessage },
    ]) {
      const model = parseStructuredChatError(input)
      expect(model.rawCode).toBe('policy_hard_refusal')
      expect(model.rawDetails).toBeNull()

      const el = await mountNode(<StructuredErrorCard model={model} onAction={() => {}} />)
      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-structured-error-details-trigger]')!.click()
      })
      const detailsBox = el.querySelector<HTMLElement>('[data-structured-error-details]')!
      const codeRow = detailsBox.querySelector<HTMLElement>('[data-inline-error-code]')!
      expect(codeRow.textContent).toBe(`${zhCnLocale.common.errorCodeLabel}: policy_hard_refusal`)
      expect(detailsBox.textContent).not.toContain(pureMessage)
      expect(detailsBox.querySelector('.whitespace-pre-wrap')).toBeNull()

      await act(async () => {
        detailsBox.querySelector<HTMLButtonElement>('[data-structured-error-copy]')!.click()
      })
      expect(copySpy).toHaveBeenLastCalledWith('code: policy_hard_refusal')
    }
  })

  it('INV-V411-SEC11-09..10: preserves all 7 machine diagnostic token families verbatim with boilerplate sentences and formatWorkspaceModifiedDetailLines, while stripping closed-set English sentinels and keeping genuine custom details', async () => {
    const tokenCases: ReadonlyArray<{
      token: string
      boilerplate: string
    }> = [
      {
        token: '[cause=acp_stop:cancelled]',
        boilerplate: 'The current permissions do not allow this operation.',
      },
      {
        token: 'native_blocked:codex',
        boilerplate: 'This native engine cannot run with the current local login or permissions.',
      },
      {
        token: 'cli_unauthenticated:claude',
        boilerplate: 'Sign in to the engine again to continue.',
      },
      {
        token: 'workspace_required:codex',
        boilerplate: 'Bind a workspace to use this operation.',
      },
      {
        token: 'backend_transient:agy:gemini-4-neon',
        boilerplate: 'The engine is temporarily unavailable. Try again or switch engines.',
      },
      {
        token: 'committed_tools:3',
        boilerplate: 'The engine is temporarily unavailable. Try again or switch engines.',
      },
      {
        token: 'StaleAttemptEpoch',
        boilerplate: 'This turn attempt is no longer current. Check its results before retrying.',
      },
    ]

    for (const tc of tokenCases) {
      // Paired in details + message
      expect(sanitizeTechnicalDetails(tc.token, tc.boilerplate)).toBe(tc.token)
      // Paired inline on same line
      const inline = `${tc.boilerplate} ${tc.token}`
      expect(sanitizeTechnicalDetails(inline, inline)).toBe(tc.token)
    }

    // Multiple tokens paired together stay verbatim & deduplicated
    const multiInline =
      'The engine is temporarily unavailable. Try again or switch engines. backend_transient:agy:gemini-4-neon committed_tools:2 [cause=acp_host_stream]'
    expect(sanitizeTechnicalDetails(multiInline, multiInline)).toBe(
      'backend_transient:agy:gemini-4-neon committed_tools:2 [cause=acp_host_stream]',
    )

    // Closed-set English system sentinels strip cleanly to null (or keep only diagnostic token)
    const closedSentinels = [
      'PolicyHardRefusal',
      'BackendUnavailable',
      'Requested action was rejected.',
      'Approval closed without authorization.',
      'Group operation denied.',
      'Blocked in read-only plan mode.',
      'PolicyDenied: workspace permission boundary',
      'native_permission_denied: PolicyDenied: approval expired',
      'ProtectedPathDenied: /Users/alice/.env',
      'Unverified native action.',
      'Group loop detected. Automatic handoff stopped.',
      'No ready LLM engine route is available.',
      'Keychain storage unavailable.',
      'Unexpected protocol frame.',
    ]
    for (const sentinel of closedSentinels) {
      expect(sanitizeTechnicalDetails(sentinel, sentinel), sentinel).toBeNull()
      expect(
        sanitizeTechnicalDetails(`${sentinel} [cause=acp_host_review]`, sentinel),
        `${sentinel} + cause`,
      ).toBe('[cause=acp_host_review]')
    }

    // Genuine non-boilerplate technical details are preserved alongside diagnostic tokens
    expect(
      sanitizeTechnicalDetails(
        'HTTP 502 Bad Gateway',
        'The engine is temporarily unavailable. Try again or switch engines. [cause=acp_host_stream]',
      ),
    ).toBe('HTTP 502 Bad Gateway\n[cause=acp_host_stream]')

    // formatWorkspaceModifiedDetailLines remains 100% intact and preserves all machine diagnostic tokens verbatim
    const wsRaw =
      'Turn failed after modifying workspace files (2): src/StaleAttemptEpoch.ts, src/app.ts native_blocked:codex cli_unauthenticated:claude workspace_required:codex backend_transient:agy:gemini-4-neon committed_tools:2 StaleAttemptEpoch [cause=acp_stop:cancelled]'
    for (const locale of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await act(async () => {
        await i18n.changeLanguage(locale)
      })
      const parsed = parseStructuredChatError({
        code: 'policy_hard_refusal',
        message: wsRaw,
        details: wsRaw,
      })
      expect(parsed.rawDetails).not.toBeNull()
      const lines = (parsed.rawDetails ?? '').split('\n')
      expect(lines).toHaveLength(2)
      // Path containing StaleAttemptEpoch is preserved as a filename, never stripped
      expect(lines[0]).toContain('src/StaleAttemptEpoch.ts, src/app.ts')
      expect(lines[0]).not.toContain('[cause=')
      expect(lines[0]).not.toContain('native_blocked:')
      expect(lines[1]).toBe(
        'native_blocked:codex cli_unauthenticated:claude workspace_required:codex backend_transient:agy:gemini-4-neon committed_tools:2 StaleAttemptEpoch [cause=acp_stop:cancelled]',
      )
    }
  })

  it('enforces Demo v4.12 version parity (APP_VERSION === 4.12.0 matching ui/package.json) and 7-locale parity (3,116 keys)', () => {
    expect(DEFAULT_APP_VERSION).toBe('4.12.0')
    expect(APP_VERSION).toBe('4.12.0')
    expect(uiPackageJson.version).toBe('4.12.0')

    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3116)

    for (const [locale, data] of Object.entries(ALL_LOCALES) as Array<[LocaleCode, typeof enLocale]>) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3116)
      expect(keys, `${locale} key set`).toEqual(enKeys)
      for (const [k, val] of Object.entries(flat)) {
        if (
          k.startsWith('errors.') ||
          k.startsWith('chat.structuredErrors.') ||
          k === 'common.technicalDetails' ||
          k === 'common.errorCodeLabel'
        ) {
          expect(FORBIDDEN_RE.test(val), `${locale}.${k} FORBIDDEN_RE: ${val}`).toBe(false)
        }
        if (LATIN_LOCALES.includes(locale)) {
          expect(CJK_RE.test(val), `${locale}.${k} CJK leak: ${val}`).toBe(false)
        }
      }
    }
  })
})
