// W2-QA-FIX-UI (Defect 4 · P1 UX): Translates ProtocolError payloads and backend diagnostics
// into clear, actionable, localized plain-language messages across all 7 locales.
// Never exposes raw Rust/wire enum names (e.g. ValidationFailed, Unauthorized, SharedCheckout,
// unknown_side_effect_in_flight) in user-facing Toast text.
import type { ProtocolError } from '@hexagon/protocol-ts'
import i18n from '@/i18n'

/**
 * Maps a structured `ProtocolError` to a localized plain-language message suitable for Toasts.
 * Specific well-known backend error conditions are matched first (while strictly keeping
 * `unauthorized` distinct from `rejected_shared_checkout`), falling back to per-`ErrorCode`
 * localized messages.
 */
export function formatProtocolErrorMessage(error: ProtocolError): string {
  const raw = `${error.message ?? ''} ${error.details ?? ''}`

  // Specific actionable patterns (checked before generic code fallbacks, while NEVER
  // misclassifying a genuine `unauthorized` error as a shared-checkout protection message).
  if (
    error.code !== 'unauthorized' &&
    /shared[_\s-]?checkout|primary\s+checkout.*reclaim|cannot\s+reclaim\s+shared/i.test(raw)
  ) {
    return i18n.t('errors.sharedCheckoutProtected')
  }

  if (
    /hook.*(digest|hash|approval|expired|mismatch)|native\s+approval|expected_combined_digest/i.test(raw)
  ) {
    return i18n.t('errors.hookApprovalInvalid')
  }

  if (/viewport.*(pixel|limit|4[_,]?000[_,]?000)|physical\s+pixel/i.test(raw)) {
    return i18n.t('errors.browserViewportLimit')
  }

  if (
    /browser\s+session.*(closed|not\s+ready|not\s+open|inactive)|session\s+is\s+closed/i.test(raw)
  ) {
    return i18n.t('errors.browserSessionClosed')
  }

  switch (error.code) {
    case 'unauthorized':
      return i18n.t('errors.unauthorized')
    case 'validation_failed':
      return i18n.t('errors.validationFailed')
    case 'conflict':
      return i18n.t('errors.conflict')
    case 'not_found':
      return i18n.t('errors.notFound')
    case 'rate_limited':
      return i18n.t('errors.rateLimited')
    case 'quota_exhausted':
      return i18n.t('errors.quotaExhausted')
    case 'auth_expired':
      return i18n.t('errors.authExpired')
    case 'backend_unavailable':
      return i18n.t('errors.backendUnavailable')
    case 'backend_blocked':
      return i18n.t('errors.backendBlocked')
    case 'backend_ambiguous':
      return i18n.t('errors.backendAmbiguous')
    case 'context_overflow':
      return i18n.t('errors.contextOverflow')
    case 'unknown_side_effect_in_flight':
      return i18n.t('errors.unknownSideEffect')
    case 'policy_hard_refusal':
      return i18n.t('errors.policyHardRefusal')
    case 'permission_denied_by_user':
      return i18n.t('errors.permissionDenied')
    case 'user_cancelled':
      return i18n.t('errors.userCancelled')
    case 'stale_attempt_epoch':
      return i18n.t('errors.staleAttempt')
    case 'unbound_workspace_memory_denied':
      return i18n.t('errors.unboundWorkspaceMemory')
    case 'secret_redaction_blocked':
      return i18n.t('errors.secretRedactionBlocked')
    case 'max_bot_hops_reached':
      return i18n.t('errors.maxBotHops')
    case 'cua_unsupported':
      return i18n.t('errors.cuaUnsupported')
    case 'cua_permission_missing':
      return i18n.t('errors.cuaPermissionMissing')
    case 'cua_focus_lost':
      return i18n.t('errors.cuaFocusLost')
    case 'browser_unavailable':
      return i18n.t('errors.browserUnavailable')
    case 'protocol_version_mismatch':
      return i18n.t('errors.protocolVersionMismatch')
    case 'invalid_frame':
      return i18n.t('errors.invalidFrame')
    case 'unsupported':
      return i18n.t('errors.unsupported')
    case 'safe_integer_overflow':
      return i18n.t('errors.validationFailed')
    case 'internal':
    default: {
      const trimmed = (error.message ?? '').trim()
      const looksLikeRawEnumOrJargon =
        !trimmed ||
        /^[A-Za-z0-9_.-]+$/.test(trimmed) ||
        /\b(ValidationFailed|Unauthorized|SharedCheckout|QuotaExhausted|RateLimited|NotFound|BackendUnavailable|UnknownSideEffect|unknown_side_effect_in_flight|validation_failed|unauthorized)\b/.test(
          trimmed,
        )
      return looksLikeRawEnumOrJargon ? i18n.t('errors.internal') : trimmed
    }
  }
}
