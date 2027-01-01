// Shared helpers & D37 monochrome status mappings for Engines & Usage Center.
import type {
  AgentBackendStatus,
  AuthState,
  BackendDispatchReadiness,
  BackendUiPrimaryState,
  BackendUiSubBadge,
  InstallationState,
  ProtocolState,
  QuotaWindow,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import type { IconName } from '@/components/Icon'
import { iconKeyForBackendStatus } from '@/providerIcons'

export const DEVIN_UNSUPPORTED_REASON_RAW = 'Shared devin daemon isolation unverified'

export function formatUnsupportedUpstreamReason(reason: string): string {
  if (reason.trim() === DEVIN_UNSUPPORTED_REASON_RAW) {
    return i18n.t('engines.devinUnsupportedReason')
  }
  return reason
}

export function fmtCompact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`
  return String(Math.round(n))
}

export function fmtTime(ms: number): string {
  try {
    return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  } catch {
    return ''
  }
}

export function triggerFileDownload(filename: string, mimeType: string, content: string): void {
  // V415 §2 (INV-V415-SEC2): Fail-closed in Tauri desktop — <a download> triggers WKDownload on the
  // macOS main thread and blocks CFRunLoop inside __mac_syscall TCC; callers must use exportArtifactFile.
  if (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
    return
  }
  if (typeof document === 'undefined' || typeof URL === 'undefined' || typeof URL.createObjectURL !== 'function') {
    return
  }
  const blob = new Blob([content], { type: mimeType })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = filename
  a.click()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}

/** Honest dispatch readiness derived from `dispatch_readiness` with safe legacy fallback (D59 direct-by-default). */
export function effectiveDispatchReadiness(b: AgentBackendStatus): BackendDispatchReadiness {
  switch (b.dispatch_readiness) {
    case 'ready_direct':
    case 'ready_relay':
    case 'ready_demo':
    case 'needs_login':
    case 'quota_exhausted':
    case 'not_installed':
      return b.dispatch_readiness
    default:
      break
  }
  switch (b.ui_status.primary) {
    case 'ready':
      return b.kind === 'direct_llm' ? 'ready_relay' : 'ready_direct'
    case 'unauthenticated':
      return 'needs_login'
    case 'quota_exhausted':
      return 'quota_exhausted'
    case 'not_installed':
    default:
      return 'not_installed'
  }
}

/** Detects installed/detected CLIs whose driver is not yet enabled (e.g. protocol_incompatible or dispatch_readiness mismatch). */
export function isDriverUnsupported(b: AgentBackendStatus): boolean {
  if (b.execution_readiness?.kind === 'unsupported_upstream') return true
  return (
    (b.orthogonal.installation.kind === 'available' &&
      (b.orthogonal.protocol.kind === 'incompatible' ||
        b.ui_status.sub_badges.includes('protocol_incompatible'))) ||
    (b.dispatch_readiness === 'not_installed' && b.ui_status.primary === 'ready')
  )
}

/** P1-6A (`INV-P1BC-11`): explicit upstream-unsupported engine (e.g. unisolated Devin daemon). */
export function isUpstreamUnsupported(b: AgentBackendStatus): boolean {
  return b.execution_readiness?.kind === 'unsupported_upstream'
}

export interface EngineComplianceNotice {
  id: 'gemini_cli_migration' | 'opencode_google_unpaid_terms'
  i18nKey: 'engines.complianceNoticeGeminiCli' | 'engines.complianceNoticeOpenCode'
}

/** V42 C7 centralized compliance & licensing notice mapping for native CLI engines. */
export function engineComplianceNotice(b: AgentBackendStatus): EngineComplianceNotice | null {
  if (b.kind === 'direct_llm') return null
  const iconKey = iconKeyForBackendStatus(b)
  const idLower = b.backend_id.toLowerCase()
  const brandLower = (b.brand_key ?? '').toLowerCase()
  const productLower = (b.product_icon_key ?? '').toLowerCase()

  const isGeminiCli =
    iconKey === 'gemini-cli' ||
    iconKey === 'gemini' ||
    brandLower === 'gemini' ||
    brandLower === 'gemini-cli' ||
    productLower === 'gemini-cli' ||
    idLower === 'gemini' ||
    idLower.startsWith('gemini-') ||
    idLower.startsWith('gemini_')
  if (isGeminiCli) {
    return {
      id: 'gemini_cli_migration',
      i18nKey: 'engines.complianceNoticeGeminiCli',
    }
  }

  const isOpenCode =
    iconKey === 'opencode' ||
    brandLower === 'opencode' ||
    productLower === 'opencode' ||
    idLower === 'opencode' ||
    idLower.startsWith('opencode-') ||
    idLower.startsWith('opencode_')
  if (isOpenCode) {
    return {
      id: 'opencode_google_unpaid_terms',
      i18nKey: 'engines.complianceNoticeOpenCode',
    }
  }

  return null
}

/** Extracts user-facing detail text from `execution_readiness` when present (`reason` / `login_hint` / `caveat`). */
export function executionReadinessNote(
  b: AgentBackendStatus,
): { kind: 'auth_required' | 'experimental' | 'unsupported_upstream'; text: string } | null {
  const er = b.execution_readiness
  if (!er) return null
  if (er.kind === 'unsupported_upstream') {
    return { kind: 'unsupported_upstream', text: formatUnsupportedUpstreamReason(er.reason) }
  }
  if (er.kind === 'auth_required') {
    return { kind: 'auth_required', text: er.login_hint }
  }
  if (er.kind === 'experimental') {
    return { kind: 'experimental', text: er.caveat }
  }
  return null
}

export function isBackendDispatchReady(b: AgentBackendStatus): boolean {
  if (b.execution_readiness != null) {
    if (
      b.execution_readiness.kind === 'unsupported_upstream' ||
      b.execution_readiness.kind === 'auth_required' ||
      b.execution_readiness.kind === 'install_required'
    ) {
      return false
    }
  }
  if (isDriverUnsupported(b)) return false
  const readiness = effectiveDispatchReadiness(b)
  return readiness === 'ready_direct' || readiness === 'ready_relay' || readiness === 'ready_demo'
}

export interface EngineReadinessSummary {
  ready: number
  total: number
  actionNeeded: number
  probing: number
}

/** Unified engine readiness summary shared by Engines KPI strip, probeAllBackends, and stream settlement. */
export function summarizeEngineReadiness(backends: readonly AgentBackendStatus[]): EngineReadinessSummary {
  const total = backends.length
  const ready = backends.filter(isBackendDispatchReady).length
  const actionNeeded = total - ready
  const probing = backends.filter(
    (b) => b.orthogonal.installation.kind === 'available' && b.orthogonal.auth === 'unknown',
  ).length
  return { ready, total, actionNeeded, probing }
}

/** D59 + P1-6A honest status dot + neutral micro-badge mapping (NEVER fake green when execution_readiness or dispatch_readiness blocks). */
export function readinessBadgeMeta(
  b: AgentBackendStatus,
  t: (k: string) => string,
): { dot: 'on' | 'warn' | 'err' | 'off'; label: string; microBadge?: string } {
  if (b.execution_readiness?.kind === 'unsupported_upstream') {
    return { dot: 'off', label: t('engines.execUnsupportedUpstream') }
  }
  if (b.execution_readiness?.kind === 'auth_required') {
    return { dot: 'warn', label: t('engines.execAuthRequired') }
  }
  if (b.execution_readiness?.kind === 'install_required') {
    return { dot: 'off', label: t('engines.execInstallRequired') }
  }
  if (isDriverUnsupported(b)) {
    return { dot: 'off', label: t('engines.stateDriverUnsupported') }
  }
  const readiness = effectiveDispatchReadiness(b)
  if (
    b.execution_readiness?.kind === 'experimental' &&
    (readiness === 'ready_direct' || readiness === 'ready_relay' || readiness === 'ready_demo')
  ) {
    return {
      dot: 'warn',
      label: t('engines.execExperimental'),
      microBadge: b.kind === 'direct_llm' ? t('engines.filterApi') : t('engines.modeDirect'),
    }
  }
  switch (readiness) {
    case 'ready_direct':
      return { dot: 'on', label: t('engines.stateReady'), microBadge: t('engines.modeDirect') }
    case 'ready_relay':
      return {
        dot: 'on',
        label: t('engines.stateReady'),
        microBadge: b.kind === 'direct_llm' ? t('engines.filterApi') : t('engines.modeDirect'),
      }
    case 'ready_demo':
      return { dot: 'off', label: t('engines.modeDemo') }
    case 'needs_login':
      return { dot: 'warn', label: t('engines.stateUnauthenticated') }
    case 'quota_exhausted':
      return { dot: 'err', label: t('engines.stateQuotaExhausted') }
    case 'not_installed':
    default:
      return { dot: 'off', label: t('engines.stateNotInstalled') }
  }
}

/** D37 neutral status pill metadata: always neutral surface + 6px dot tone (zero colored pill washes). */
export function primaryBadgeMeta(
  state: BackendUiPrimaryState,
  t: (k: string) => string,
): { icon: IconName; label: string; dot: 'on' | 'warn' | 'err' | 'off' } {
  switch (state) {
    case 'ready':
      return { icon: 'circle-check', label: t('engines.stateReady'), dot: 'on' }
    case 'unauthenticated':
      return { icon: 'key', label: t('engines.stateUnauthenticated'), dot: 'warn' }
    case 'not_installed':
      return { icon: 'install', label: t('engines.stateNotInstalled'), dot: 'off' }
    case 'quota_exhausted':
      return { icon: 'warn', label: t('engines.stateQuotaExhausted'), dot: 'err' }
  }
}

export function subBadgeMeta(
  badge: BackendUiSubBadge,
  t: (k: string) => string,
): { dot: 'warn' | 'err' | 'off' | 'on'; label: string } {
  switch (badge) {
    case 'ambiguous_binary':
      return { dot: 'warn', label: t('engines.badgeAmbiguous') }
    case 'blocked_signature':
      return { dot: 'err', label: t('engines.badgeBlocked') }
    case 'protocol_incompatible':
      return { dot: 'err', label: t('engines.badgeIncompatible') }
    case 'auth_unknown':
      return { dot: 'off', label: t('engines.badgeAuthUnknown') }
    case 'auth_expired':
      return { dot: 'warn', label: t('engines.badgeAuthExpired') }
    case 'degraded':
      return { dot: 'warn', label: t('engines.badgeDegraded') }
    case 'installing':
      return { dot: 'off', label: t('engines.badgeInstalling') }
    case 'authenticating':
      return { dot: 'off', label: t('engines.badgeAuthenticating') }
  }
}

export function installStateLabel(state: InstallationState, t: (k: string) => string): string {
  switch (state.kind) {
    case 'available':
      return t('engines.diagInstallAvailable')
    case 'missing':
      return t('engines.diagInstallMissing')
    case 'ambiguous':
      return t('engines.badgeAmbiguous')
    case 'blocked':
      return t('engines.badgeBlocked')
  }
}

export function authStateLabel(state: AuthState, t: (k: string) => string): string {
  switch (state) {
    case 'authenticated':
      return t('engines.diagAuthAuthenticated')
    case 'configured':
      return t('engines.diagAuthConfigured')
    case 'signed_out':
      return t('engines.stateUnauthenticated')
    case 'expired':
      return t('engines.badgeAuthExpired')
    case 'not_required':
      return t('engines.diagAuthNotRequired')
    case 'unknown':
      return t('common.unknown')
  }
}

export function protocolStateLabel(state: ProtocolState, t: (k: string) => string): string {
  switch (state.kind) {
    case 'cli':
      return t('engines.filterCli')
    case 'acp':
      return t('engines.filterAcp')
    case 'incompatible':
      return t('engines.badgeIncompatible')
    case 'unknown':
      return t('common.unknown')
  }
}

export function guideSummaryCopy(
  backend: AgentBackendStatus,
  t: (k: string, opts?: Record<string, unknown>) => string,
): string {
  const er = backend.execution_readiness
  if (er != null) {
    switch (er.kind) {
      case 'unsupported_upstream':
        return t('engines.guideDescUnsupportedUpstream', {
          reason: formatUnsupportedUpstreamReason(er.reason),
        })
      case 'auth_required':
        return er.login_hint || t('engines.guideDescCliAuth')
      case 'install_required':
        return backend.orthogonal.installation.kind === 'ambiguous'
          ? t('engines.guideDescAmbiguous')
          : t('engines.guideDescNotInstalled')
      case 'experimental':
        return t('engines.guideDescExperimental', { caveat: er.caveat })
      case 'ready':
        return backend.ui_status.primary === 'quota_exhausted'
          ? t('engines.guideDescQuota')
          : t('engines.guideDescReady')
    }
  }
  if (isDriverUnsupported(backend)) {
    return t('engines.guideDescDriverUnsupported')
  }
  if (backend.ui_status.primary === 'not_installed') {
    if (backend.orthogonal.installation.kind === 'ambiguous') {
      return t('engines.guideDescAmbiguous')
    }
    return t('engines.guideDescNotInstalled')
  }
  if (backend.ui_status.primary === 'quota_exhausted') {
    return t('engines.guideDescQuota')
  }
  if (backend.ui_status.primary === 'ready') {
    return t('engines.guideDescReady')
  }
  if (backend.kind === 'direct_llm') {
    return t('engines.guideDescApiKey')
  }
  return t('engines.guideDescCliAuth')
}

export function quotaBarToneClass(remainingPct: number): string {
  if (remainingPct <= 10) return 'bg-red'
  if (remainingPct <= 20) return 'bg-orange'
  return 'bg-ink/70'
}

export function formatWindowDuration(w: QuotaWindow): string {
  if (w.duration_s != null && Number.isFinite(w.duration_s) && w.duration_s > 0) {
    if (w.duration_s >= 86_400) {
      return `${Math.max(1, Math.round(w.duration_s / 86_400))}d`
    }
    if (w.duration_s >= 3_600) {
      return `${Math.max(1, Math.round(w.duration_s / 3_600))}h`
    }
    return `${Math.max(1, Math.round(w.duration_s / 60))}m`
  }
  const id = w.window_id.trim().toLowerCase()
  if (id === 'five_hour' || id === '5h' || id.includes('five_hour') || id.includes('5h')) return '5h'
  if (
    id === 'seven_day' ||
    id === '7d' ||
    id.includes('seven_day') ||
    id.includes('7d') ||
    id === 'weekly' ||
    id.includes('weekly')
  ) {
    return '7d'
  }
  if (id === 'one_hour' || id === '1h' || id.includes('one_hour')) return '1h'
  if (id === 'one_day' || id === '24h' || id === '1d' || id === 'daily') return '1d'
  if (id === 'thirty_day' || id === '30d' || id === 'monthly') return '30d'
  const compact = id.match(/^(\d+)\s*(d|h|m)$/)
  if (compact) return `${compact[1]}${compact[2]}`
  return w.window_id
}
