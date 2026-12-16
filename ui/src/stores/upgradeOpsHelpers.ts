// Pure Wave 3.4A upgrade error classification & recovery checkpoint helpers (keeps upgradeOpsSlice <= 460L).
import type { RecoveryQueueSnapshot, UpgradeRollbackReason, UpgradeStatusSnapshot } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { normalizeProtocolError } from '@/transport'

export type AppUpdateChannel = 'stable' | 'beta' | 'nightly'

export type AppUpdateUiStage =
  | 'idle'
  | 'available'
  | 'downloading'
  | 'verified'
  | 'countdown'
  | 'ready_manual'
  | 'restarting'
  | 'error'

export interface AppUpdateUiError {
  kind: 'offline' | 'signature_invalid' | 'rollback' | 'generic'
  message: string
  technicalDetail?: string
  restoredVersion?: string
}

export interface UpdateResumeBannerState {
  version: string
  restoredSessionCount: number
  failClosedCount: number
  firstNeedsYouId: string | null
  dismissed: boolean
}

export type DaemonRestartStage = 'idle' | 'draining' | 'restarting' | 'reconnected'

export function classifyUpgradeError(err: unknown): AppUpdateUiError {
  const pe = normalizeProtocolError(err)
  const lower = pe.message.toLowerCase()
  if (
    pe.code === 'backend_unavailable' ||
    lower.includes('network') ||
    lower.includes('offline') ||
    lower.includes('unreachable') ||
    lower.includes('connect')
  ) {
    return {
      kind: 'offline',
      message: i18n.t('updates.errorOffline'),
      technicalDetail: `${pe.code}: ${pe.message}`,
    }
  }
  if (lower.includes('signature') || lower.includes('ed25519') || lower.includes('digest')) {
    return {
      kind: 'signature_invalid',
      message: i18n.t('updates.errorSignature'),
      technicalDetail: `${pe.code}: ${pe.message}`,
    }
  }
  return {
    kind: 'generic',
    message: i18n.t('updates.errorOffline'),
    technicalDetail: `${pe.code}: ${pe.message}`,
  }
}

export function mapRollbackReasonToUiError(
  restoredVersion: string,
  reason: UpgradeRollbackReason,
): AppUpdateUiError {
  const isSig = reason.kind === 'signature_invalid' || reason.kind === 'digest_mismatch'
  if (isSig) {
    return {
      kind: 'signature_invalid',
      message: i18n.t('updates.errorSignature'),
      technicalDetail: reason.kind,
    }
  }
  const technicalDetail =
    reason.kind === 'trial_failed'
      ? reason.detail
      : `${reason.kind} (${reason.elapsed_ms}ms/${reason.timeout_ms}ms)`
  return {
    kind: 'rollback',
    message: i18n.t('updates.errorRollback', { version: restoredVersion }),
    restoredVersion,
    technicalDetail,
  }
}

export function projectIdleStageFromStatus(
  status: UpgradeStatusSnapshot | null,
  downloadSuppressed = false,
): { stage: AppUpdateUiStage; error: AppUpdateUiError | null } | null {
  if (!status) return null
  const phase = status.phase
  if (phase.kind === 'staged_verified') {
    return { stage: 'ready_manual', error: null }
  }
  if (phase.kind === 'downloading' && !downloadSuppressed) {
    return { stage: 'downloading', error: null }
  }
  if (phase.kind === 'rolled_back') {
    return {
      stage: 'error',
      error: mapRollbackReasonToUiError(phase.restored_version, phase.reason),
    }
  }
  return null
}

export function countFailClosedRecoveryEntries(queue: RecoveryQueueSnapshot | null): number {
  return (queue?.entries ?? []).filter(
    (entry) =>
      entry.status !== 'completed' &&
      entry.status !== 'cancelled' &&
      entry.disposition.kind !== 'terminal' &&
      (entry.has_unknown_external_write ||
        entry.has_pending_human_approval ||
        entry.disposition.kind === 'pending_human_approval_review' ||
        entry.disposition.kind === 'outcome_unknown_review'),
  ).length
}
