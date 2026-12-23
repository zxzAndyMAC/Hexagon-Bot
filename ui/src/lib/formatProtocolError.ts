// W2-QA-FIX-UI (Defect 4 · P1 UX): Translates ProtocolError payloads and backend diagnostics
// into clear, actionable, localized plain-language messages across all 7 locales.
// Never exposes raw Rust/wire enum names (e.g. ValidationFailed, Unauthorized, SharedCheckout,
// unknown_side_effect_in_flight) in user-facing Toast text.
import type {
  AgentBackendStatus,
  ErrorCode,
  ErrorRecoveryAction,
  ProtocolError,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'

export type StructuredErrorCategory =
  | 'backend_blocked'
  | 'cli_unauthenticated'
  | 'workspace_required'
  | 'backend_transient'
  | 'generic'

export type StructuredErrorActionKind =
  | 'open_permissions_settings'
  | 'open_providers_settings'
  | 'open_engines_usage'
  | 'bind_workspace'
  | 'retry_last_turn'
  | 'switch_backend'
  | 'inspect_unknown_side_effect'

export interface StructuredErrorAction {
  kind: StructuredErrorActionKind
  label: string
  turnId?: string
}

export interface StructuredErrorModel {
  category: StructuredErrorCategory
  title: string
  reason: string
  primaryAction: StructuredErrorAction | null
  secondaryAction: StructuredErrorAction | null
  rawCode: string | null
  rawDetails: string | null
}

const BARE_ENUM_RE =
  /^(?:BackendUnavailable|PolicyHardRefusal|AuthExpired|QuotaExhausted|RateLimited|ValidationFailed|Unauthorized|NotFound|Conflict|BackendBlocked|BackendAmbiguous|ContextOverflow|UnknownSideEffectInFlight|UnboundWorkspaceMemoryDenied|SecretRedactionBlocked|Unsupported|InvalidFrame|MaxBotHopsReached|Internal|backend_unavailable|policy_hard_refusal|auth_expired|quota_exhausted|rate_limited|validation_failed|unauthorized|secret_redaction_blocked|unsupported|invalid_frame|max_bot_hops_reached)$/i

function lookupEngineLabel(
  rawId: string | null | undefined,
  backends?: AgentBackendStatus[],
): string {
  const cleaned = (rawId ?? '').trim()
  if (!cleaned || BARE_ENUM_RE.test(cleaned)) {
    return i18n.t('chat.structuredErrors.defaultEngine')
  }
  const matched = backends?.find(
    (b) =>
      b.backend_id.toLowerCase() === cleaned.toLowerCase() ||
      b.brand_key?.toLowerCase() === cleaned.toLowerCase() ||
      b.display_name.toLowerCase() === cleaned.toLowerCase(),
  )
  return matched?.display_name ?? cleaned
}

function lookupModelLabel(
  rawModel: string | null | undefined,
  rawEngine: string | null | undefined,
  backends?: AgentBackendStatus[],
): string {
  const modelClean = (rawModel ?? '').trim()
  if (modelClean && !BARE_ENUM_RE.test(modelClean)) {
    for (const b of backends ?? []) {
      const desc = b.model_descriptors?.find((m) => m.id === modelClean)
      if (desc?.display_name) return desc.display_name
    }
    return modelClean
  }
  if (rawEngine) return lookupEngineLabel(rawEngine, backends)
  return i18n.t('chat.structuredErrors.defaultModel')
}

export function isStructuredSystemNoticeError(
  code?: string | null,
  message?: string | null,
): boolean {
  if (code != null && String(code).trim().length > 0) return true
  const msg = (message ?? '').trim()
  if (!msg) return false
  if (/^(?:backend_blocked|cli_unauthenticated|workspace_required|backend_transient)\b/i.test(msg)) {
    return true
  }
  return BARE_ENUM_RE.test(msg)
}

export function parseStructuredChatError(input: {
  code?: ErrorCode | string | null
  message?: string | null
  details?: string | null
  recovery_action?: ErrorRecoveryAction | null
  backends?: AgentBackendStatus[]
}): StructuredErrorModel {
  const code = input.code ? String(input.code) : null
  const message = (input.message ?? '').trim()
  const details = (input.details ?? '').trim()
  const combined = `${message} ${details}`.trim()
  const action = input.recovery_action ?? null
  const rawDetails = [details, message && message !== details ? message : null]
    .filter(Boolean)
    .join('\n') || null

  const blockedMatch = /backend_blocked(?::([^\s:,;]+))?/i.exec(combined)
  if (action?.kind === 'open_permissions_settings' || code === 'backend_blocked' || blockedMatch) {
    const engine = lookupEngineLabel(blockedMatch?.[1], input.backends)
    const preferPermissions = action?.kind === 'open_permissions_settings'
    const permAction: StructuredErrorAction = {
      kind: 'open_permissions_settings',
      label: i18n.t('chat.structuredErrors.actionOpenPermissions'),
    }
    const enginesAction: StructuredErrorAction = {
      kind: 'open_engines_usage',
      label: i18n.t('chat.structuredErrors.actionCheckEngines'),
    }
    return {
      category: 'backend_blocked',
      title: i18n.t('chat.structuredErrors.backendBlockedTitle', { engine }),
      reason: i18n.t('chat.structuredErrors.backendBlockedDesc'),
      primaryAction: preferPermissions ? permAction : enginesAction,
      secondaryAction: preferPermissions ? enginesAction : permAction,
      rawCode: code ?? 'backend_blocked',
      rawDetails,
    }
  }

  const unauthMatch = /cli_unauthenticated(?::([^\s:,;]+))?/i.exec(combined)
  if (action?.kind === 'reauthenticate' || code === 'auth_expired' || unauthMatch) {
    const engineId =
      action?.kind === 'reauthenticate' ? action.backend_id : unauthMatch?.[1]
    const engine = lookupEngineLabel(engineId, input.backends)
    return {
      category: 'cli_unauthenticated',
      title: i18n.t('chat.structuredErrors.unauthTitle', { engine }),
      reason: i18n.t('chat.structuredErrors.unauthDesc'),
      primaryAction: {
        kind: 'open_engines_usage',
        label: i18n.t('chat.structuredErrors.actionGoLogin'),
      },
      secondaryAction: null,
      rawCode: code ?? 'auth_expired',
      rawDetails,
    }
  }

  const wsMatch = /workspace_required(?::([^\s:,;]+))?/i.exec(combined)
  if (action?.kind === 'bind_workspace' || code === 'unbound_workspace_memory_denied' || wsMatch) {
    return {
      category: 'workspace_required',
      title: i18n.t('chat.structuredErrors.workspaceRequiredTitle'),
      reason: i18n.t('chat.structuredErrors.workspaceRequiredDesc'),
      primaryAction: {
        kind: 'bind_workspace',
        label: i18n.t('chat.structuredErrors.actionPickWorkspace'),
      },
      secondaryAction: null,
      rawCode: code ?? 'policy_hard_refusal',
      rawDetails,
    }
  }

  const transientMatch = /backend_transient(?::([^\s:,;]+))?(?::([^\s:,;]+))?/i.exec(combined)
  if (
    action?.kind === 'switch_backend' ||
    code === 'backend_unavailable' ||
    transientMatch ||
    /^BackendUnavailable$/i.test(message)
  ) {
    const model = lookupModelLabel(transientMatch?.[2], transientMatch?.[1], input.backends)
    return {
      category: 'backend_transient',
      title: i18n.t('chat.structuredErrors.transientTitle', { model }),
      reason: i18n.t('chat.structuredErrors.transientDesc'),
      primaryAction: {
        kind: 'retry_last_turn',
        label: i18n.t('common.retry'),
      },
      secondaryAction: {
        kind: 'switch_backend',
        label: i18n.t('chat.structuredErrors.actionSwitchEngine'),
      },
      rawCode: code ?? 'backend_unavailable',
      rawDetails,
    }
  }

  const normalizedMsg =
    message && !BARE_ENUM_RE.test(message)
      ? message
      : formatProtocolErrorMessage({
          code: (code as ErrorCode) ?? 'internal',
          message,
          details: details || null,
          retryable: false,
          recovery_action: action ?? { kind: 'none' },
        })

  let primaryAction: StructuredErrorAction | null = null
  if (action?.kind === 'inspect_unknown_side_effect') {
    primaryAction = {
      kind: 'inspect_unknown_side_effect',
      label: i18n.t('chat.errorInspectUnknown'),
      turnId: action.turn_id,
    }
  } else if (action?.kind === 'open_engine_center') {
    primaryAction = {
      kind: 'open_engines_usage',
      label: i18n.t('chat.errorOpenEngineCenter'),
    }
  } else if (action?.kind === 'request_os_permission') {
    primaryAction = {
      kind: 'open_permissions_settings',
      label: i18n.t('chat.errorRequestPermission'),
    }
  }

  return {
    category: 'generic',
    title: normalizedMsg,
    reason: code === 'policy_hard_refusal' ? i18n.t('errors.policyHardRefusal') : '',
    primaryAction,
    secondaryAction: null,
    rawCode: code,
    rawDetails,
  }
}

/**
 * Maps a structured `ProtocolError` to a localized plain-language message suitable for Toasts.
 * Specific well-known backend error conditions are matched first (while strictly keeping
 * `unauthorized` distinct from `rejected_shared_checkout`), falling back to per-`ErrorCode`
 * localized messages.
 */
export function formatProtocolErrorMessage(error: ProtocolError): string {
  const raw = `${error.message ?? ''} ${error.details ?? ''}`

  if (/backend_blocked(?::[^\s:,;]+)?/i.test(raw) || error.recovery_action?.kind === 'open_permissions_settings') {
    const m = /backend_blocked(?::([^\s:,;]+))?/i.exec(raw)
    return i18n.t('chat.structuredErrors.backendBlockedTitle', {
      engine: lookupEngineLabel(m?.[1]),
    })
  }
  if (/cli_unauthenticated/i.test(raw)) {
    const m = /cli_unauthenticated(?::([^\s:,;]+))?/i.exec(raw)
    return i18n.t('chat.structuredErrors.unauthTitle', {
      engine: lookupEngineLabel(m?.[1]),
    })
  }
  if (/workspace_required/i.test(raw) || error.recovery_action?.kind === 'bind_workspace') {
    return i18n.t('chat.structuredErrors.workspaceRequiredTitle')
  }
  if (/backend_transient/i.test(raw)) {
    const m = /backend_transient(?::([^\s:,;]+))?(?::([^\s:,;]+))?/i.exec(raw)
    return i18n.t('chat.structuredErrors.transientTitle', {
      model: lookupModelLabel(m?.[2], m?.[1]),
    })
  }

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
        BARE_ENUM_RE.test(trimmed) ||
        /^[A-Za-z0-9_.-]+$/.test(trimmed) ||
        /\b(ValidationFailed|Unauthorized|SharedCheckout|QuotaExhausted|RateLimited|NotFound|BackendUnavailable|UnknownSideEffect|SecretRedactionBlocked|Unsupported|InvalidFrame|MaxBotHopsReached|unknown_side_effect_in_flight|validation_failed|unauthorized|secret_redaction_blocked|max_bot_hops_reached)\b/.test(
          trimmed,
        )
      return looksLikeRawEnumOrJargon ? i18n.t('errors.internal') : trimmed
    }
  }
}
