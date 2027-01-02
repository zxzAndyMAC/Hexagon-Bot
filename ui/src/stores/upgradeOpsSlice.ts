// Wave 3.4A Hot Upgrade 7-State Machine, Post-Restart Recovery Banner & Safe Daemon Restart Slice.
import type {
  AppUpdateAvailability,
  AppUpdateProgressEvent,
  SafeU64,
  SessionId,
  Sha256Hex,
  UpgradeStatusSnapshot,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError, requireNativeCommand } from '@/transport'
import {
  classifyUpgradeError,
  countFailClosedRecoveryEntries,
  mapRollbackReasonToUiError,
  projectIdleStageFromStatus,
  type AppUpdateChannel,
  type AppUpdateUiError,
  type AppUpdateUiStage,
  type DaemonRestartStage,
  type UpdateResumeBannerState,
} from './upgradeOpsHelpers'
import type { W3Slice, W3SliceHost } from './w3Types'

const UPGRADE_ACK_COMMITTED_KEY = 'hex.upgrade.ackCommitted'
const UPGRADE_RESUME_CONSUMED_KEY = 'hex.upgrade.resumeConsumedAt'

function readAckCommittedWatermark(): string | null {
  try {
    return typeof localStorage !== 'undefined' ? localStorage.getItem(UPGRADE_ACK_COMMITTED_KEY) : null
  } catch {
    return null
  }
}

function writeAckCommittedWatermark(watermark: string): void {
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(UPGRADE_ACK_COMMITTED_KEY, watermark)
    }
  } catch {
    // Ignore storage access or quota failures
  }
}

function readResumeConsumedWatermark(): string | null {
  try {
    return typeof localStorage !== 'undefined' ? localStorage.getItem(UPGRADE_RESUME_CONSUMED_KEY) : null
  } catch {
    return null
  }
}

function writeResumeConsumedWatermark(watermark: string): void {
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(UPGRADE_RESUME_CONSUMED_KEY, watermark)
    }
  } catch {
    // Ignore storage access or quota failures
  }
}

export type {
  AppUpdateChannel,
  AppUpdateUiError,
  AppUpdateUiStage,
  DaemonRestartStage,
  UpdateResumeBannerState,
} from './upgradeOpsHelpers'

export interface UpgradeOpsSlice {
  appUpdateInfo: AppUpdateAvailability | null
  appUpdateChecking: boolean
  appUpdateProgress: AppUpdateProgressEvent | null
  appUpdateSpeedBps: number | null
  appUpdateError: AppUpdateUiError | null
  appUpdateChannel: AppUpdateChannel
  appUpdateStage: AppUpdateUiStage
  appUpdateCountdownSec: number | null
  appUpdateLaterDismissedVersion: string | null
  resumeBanner: UpdateResumeBannerState | null
  highlightedNeedsYouId: string | null
  daemonRestartStage: DaemonRestartStage
  daemonPid: number | null

  setAppUpdateChannel: (channel: AppUpdateChannel) => void
  checkAppUpdate: () => Promise<AppUpdateAvailability | null>
  dismissAppUpdateForLater: () => void
  startAppUpdateDownload: () => Promise<boolean>
  cancelAppUpdateDownload: () => Promise<void>
  onAppUpdateProgressEvent: (event: AppUpdateProgressEvent) => void
  syncUpgradeStageFromStatus: (status: UpgradeStatusSnapshot | null) => void
  cancelAppUpdateCountdown: () => void
  executeAppUpdateRestart: () => Promise<boolean>
  hydratePostRestartResume: (opts?: { userNavigated?: boolean; restoredVersion?: string }) => Promise<void>
  dismissResumeBanner: () => void
  inspectFailClosedRecovery: () => void
  clearHighlightedNeedsYou: () => void
  restartDaemonSafely: () => Promise<boolean>
  resetUpgradeOpsTransient: () => void
}

export function createUpgradeOpsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): UpgradeOpsSlice {
  let checkSeq = 0
  let resumeSeq = 0
  let verifiedTimer: ReturnType<typeof setTimeout> | null = null
  let countdownInterval: ReturnType<typeof setInterval> | null = null
  let restartStageTimer: ReturnType<typeof setTimeout> | null = null
  let lastProgressSample: { bytes: number; ts: number } | null = null
  let countdownCancelled = false
  let downloadSuppressed = false

  const clearUpgradeTimers = () => {
    if (verifiedTimer) {
      clearTimeout(verifiedTimer)
      verifiedTimer = null
    }
    if (countdownInterval) {
      clearInterval(countdownInterval)
      countdownInterval = null
    }
  }

  const clearRestartStageTimer = () => {
    if (restartStageTimer) {
      clearTimeout(restartStageTimer)
      restartStageTimer = null
    }
  }

  const startCountdown = (expectedClient: T['client']) => {
    clearUpgradeTimers()
    if (countdownCancelled || get().client !== expectedClient) return
    set({ appUpdateStage: 'countdown', appUpdateCountdownSec: 3 } as Partial<T>)
    let remaining = 3
    countdownInterval = setInterval(() => {
      if (countdownCancelled || get().client !== expectedClient) {
        clearUpgradeTimers()
        return
      }
      remaining -= 1
      if (remaining > 0) {
        set({ appUpdateCountdownSec: remaining } as Partial<T>)
      } else {
        clearUpgradeTimers()
        set({ appUpdateCountdownSec: 0 } as Partial<T>)
        void get().executeAppUpdateRestart()
      }
    }, 1_000)
  }

  return {
    appUpdateInfo: null,
    appUpdateChecking: false,
    appUpdateProgress: null,
    appUpdateSpeedBps: null,
    appUpdateError: null,
    appUpdateChannel: 'stable',
    appUpdateStage: 'idle',
    appUpdateCountdownSec: null,
    appUpdateLaterDismissedVersion: null,
    resumeBanner: null,
    highlightedNeedsYouId: null,
    daemonRestartStage: 'idle',
    daemonPid: null,

    setAppUpdateChannel: (channel) => set({ appUpdateChannel: channel } as Partial<T>),

    checkAppUpdate: async () => {
      const client = get().client
      const seq = ++checkSeq
      set({ appUpdateChecking: true, appUpdateError: null } as Partial<T>)
      try {
        const res = await client.query({ op: 'check_app_update' })
        if (get().client !== client || seq !== checkSeq) return null
        if (res.op === 'app_update_info') {
          const curStage = get().appUpdateStage
          const keepBusy =
            curStage === 'downloading' ||
            curStage === 'verified' ||
            curStage === 'countdown' ||
            curStage === 'ready_manual' ||
            curStage === 'restarting'
          set({
            appUpdateInfo: res.info,
            appUpdateChecking: false,
            appUpdateStage: keepBusy ? curStage : res.info.update_available ? 'available' : 'idle',
            appUpdateLaterDismissedVersion: null,
          } as Partial<T>)
          return res.info
        }
        set({ appUpdateChecking: false } as Partial<T>)
        return null
      } catch (err) {
        if (get().client !== client || seq !== checkSeq) return null
        set({
          appUpdateChecking: false,
          appUpdateStage: 'error',
          appUpdateError: classifyUpgradeError(err),
        } as Partial<T>)
        return null
      }
    },

    dismissAppUpdateForLater: () => {
      set({ appUpdateLaterDismissedVersion: get().appUpdateInfo?.latest_version ?? null } as Partial<T>)
    },

    startAppUpdateDownload: async () => {
      const state = get()
      const client = state.client
      const targetVersion = state.appUpdateInfo?.latest_version?.trim()
      const expectedSha256 = state.appUpdateInfo?.payload_sha256?.trim()
      if (!targetVersion || !expectedSha256) return false

      clearUpgradeTimers()
      countdownCancelled = false
      downloadSuppressed = false
      lastProgressSample = { bytes: 0, ts: Date.now() }
      set({
        appUpdateStage: 'downloading',
        appUpdateError: null,
        appUpdateCountdownSec: null,
        appUpdateSpeedBps: null,
      } as Partial<T>)

      try {
        const res = await client.command({
          op: 'start_app_update_download',
          target_version: targetVersion,
          expected_sha256: expectedSha256 as Sha256Hex,
        })
        if (get().client !== client) return false
        return res.op === 'app_update_download_started'
      } catch (err) {
        if (get().client !== client) return false
        set({ appUpdateStage: 'error', appUpdateError: classifyUpgradeError(err) } as Partial<T>)
        return false
      }
    },

    cancelAppUpdateDownload: async () => {
      const client = get().client
      clearUpgradeTimers()
      countdownCancelled = true
      downloadSuppressed = true
      lastProgressSample = null
      try {
        const res = await client.command({ op: 'cancel_app_update' })
        if (get().client !== client) return
        const nextStatus: UpgradeStatusSnapshot | null =
          res.op === 'app_update_cancelled' ? res.status : get().upgradeStatus
        set({
          upgradeStatus: nextStatus,
          appUpdateProgress: null,
          appUpdateSpeedBps: null,
          appUpdateCountdownSec: null,
          appUpdateStage: get().appUpdateInfo?.update_available ? 'available' : 'idle',
        } as Partial<T>)
      } catch (err) {
        if (get().client !== client) return
        set({ appUpdateStage: 'error', appUpdateError: classifyUpgradeError(err) } as Partial<T>)
      }
    },

    onAppUpdateProgressEvent: (event) => {
      const client = get().client
      const now = event.timestamp_ms || Date.now()
      let speedBps = get().appUpdateSpeedBps
      if (lastProgressSample && now > lastProgressSample.ts && event.downloaded_bytes >= lastProgressSample.bytes) {
        const dtSec = Math.max(0.05, (now - lastProgressSample.ts) / 1_000)
        speedBps = Math.round((event.downloaded_bytes - lastProgressSample.bytes) / dtSec)
      }
      lastProgressSample = { bytes: event.downloaded_bytes, ts: now }

      const phase = event.status.phase
      if (downloadSuppressed && (phase.kind === 'downloading' || phase.kind === 'staged_verified')) {
        return
      }
      if (phase.kind === 'downloading') {
        set({
          upgradeStatus: event.status,
          appUpdateProgress: event,
          appUpdateSpeedBps: speedBps,
          appUpdateStage: 'downloading',
          appUpdateError: null,
        } as Partial<T>)
        return
      }
      if (phase.kind === 'staged_verified') {
        const curStage = get().appUpdateStage
        if (countdownCancelled) {
          set({
            upgradeStatus: event.status,
            appUpdateProgress: event,
            appUpdateSpeedBps: speedBps,
            appUpdateError: null,
            appUpdateCountdownSec: null,
            appUpdateStage: curStage === 'restarting' ? 'restarting' : 'ready_manual',
          } as Partial<T>)
          return
        }
        const preserveStage =
          curStage === 'countdown' || curStage === 'ready_manual' || curStage === 'restarting'
        set({
          upgradeStatus: event.status,
          appUpdateProgress: event,
          appUpdateSpeedBps: speedBps,
          appUpdateError: null,
          appUpdateStage: preserveStage ? curStage : 'verified',
        } as Partial<T>)
        if (!preserveStage) {
          clearUpgradeTimers()
          verifiedTimer = setTimeout(() => {
            verifiedTimer = null
            startCountdown(client)
          }, 300)
        }
        return
      }
      if (phase.kind === 'rolled_back') {
        clearUpgradeTimers()
        set({
          upgradeStatus: event.status,
          appUpdateProgress: event,
          appUpdateCountdownSec: null,
          appUpdateStage: 'error',
          appUpdateError: mapRollbackReasonToUiError(phase.restored_version, phase.reason),
        } as Partial<T>)
        return
      }
      set({ upgradeStatus: event.status, appUpdateProgress: event } as Partial<T>)
    },

    syncUpgradeStageFromStatus: (status) => {
      if (get().appUpdateStage !== 'idle') return
      const projected = projectIdleStageFromStatus(status, downloadSuppressed)
      if (!projected) return
      set({
        appUpdateStage: projected.stage,
        appUpdateCountdownSec: null,
        appUpdateError: projected.error,
      } as Partial<T>)
    },

    cancelAppUpdateCountdown: () => {
      countdownCancelled = true
      clearUpgradeTimers()
      set({ appUpdateStage: 'ready_manual', appUpdateCountdownSec: null } as Partial<T>)
    },

    executeAppUpdateRestart: async () => {
      const state = get()
      if (state.appUpdateStage === 'restarting') return false
      const client = state.client
      const phase = state.upgradeStatus?.phase
      const targetVersion =
        phase?.kind === 'staged_verified' ? phase.target_version : state.appUpdateInfo?.latest_version ?? null
      const binaryDigest =
        phase?.kind === 'staged_verified' ? phase.binary_digest : state.appUpdateInfo?.payload_sha256 ?? null
      if (!targetVersion || !binaryDigest) return false

      clearUpgradeTimers()
      set({ appUpdateStage: 'restarting', appUpdateCountdownSec: null, appUpdateError: null } as Partial<T>)

      const openSessionIds: SessionId[] = state.sessions
        .filter((s) => !s.archived)
        .slice(0, 32)
        .map((s) => s.session_id)
      try {
        await client.command({
          op: 'save_ui_resume_state',
          state: {
            active_session_id: state.activeSessionId ?? null,
            open_session_ids: openSessionIds,
            split_session_id: state.splitPaneSessionIds?.[0] ?? null,
            updated_at_ms: Date.now() as SafeU64,
          },
        })
      } catch {
        // Non-fatal: still proceed to prepare verified restart
      }

      get().beginNativePrompt()
      try {
        const prepared = await requireNativeCommand(client, 'prepare_app_update_restart')({
          op: 'prepare_app_update_restart',
          target_version: targetVersion,
          expected_sha256: binaryDigest as Sha256Hex,
          host_approval_receipt_id: null,
        })
        if (get().client !== client) return false
        if (prepared.op !== 'app_update_restart_prepared') {
          set({ appUpdateStage: 'ready_manual' } as Partial<T>)
          return false
        }
        if (!client.applyAppUpdateRestart) {
          set({ appUpdateStage: 'ready_manual', appUpdateCountdownSec: null } as Partial<T>)
          get().pushToast({ tone: 'info', text: i18n.t('ide.desktopOnlyAction') })
          return false
        }
        const outcome = await client.applyAppUpdateRestart({
          targetVersion: prepared.target_version,
          binaryDigest: prepared.binary_digest,
        })
        if (get().client !== client) return false
        if (outcome.outcome === 'rolled_back') {
          const restoredVer = get().upgradeStatus?.current_version ?? '0.2.0'
          set({
            appUpdateStage: 'error',
            appUpdateError: {
              kind: 'rollback',
              message: i18n.t('updates.errorRollback', { version: restoredVer }),
              restoredVersion: restoredVer,
              technicalDetail: outcome.reason,
            },
          } as Partial<T>)
          return false
        }
        set({
          appUpdateStage: 'idle',
          appUpdateProgress: null,
          appUpdateInfo: get().appUpdateInfo
            ? {
                ...get().appUpdateInfo!,
                current_version: outcome.active_version,
                latest_version: outcome.active_version,
                update_available: false,
              }
            : null,
        } as Partial<T>)
        await get().hydratePostRestartResume({ restoredVersion: outcome.active_version })
        return true
      } catch (err) {
        if (get().client !== client) return false
        const pe = normalizeProtocolError(err)
        if (pe.code === 'user_cancelled') {
          countdownCancelled = true
          set({ appUpdateStage: 'ready_manual', appUpdateCountdownSec: null } as Partial<T>)
          return false
        }
        set({ appUpdateStage: 'error', appUpdateError: classifyUpgradeError(err) } as Partial<T>)
        return false
      } finally {
        get().endNativePrompt()
      }
    },

    hydratePostRestartResume: async (opts) => {
      const client = get().client
      const seq = ++resumeSeq
      const initialActiveId = get().activeSessionId
      try {
        const [resumeRes, recoveryRes, statusRes] = await Promise.all([
          client.query({ op: 'get_ui_resume_state' }).catch(() => null),
          client.query({ op: 'list_recovery_checkpoints', include_terminal: false }).catch(() => null),
          client.query({ op: 'get_upgrade_status' }).catch(() => null),
        ])
        if (get().client !== client || seq !== resumeSeq) return

        const state = get()
        const validSessionIds = new Set(state.sessions.filter((s) => !s.archived).map((s) => s.session_id))
        const resumeState = resumeRes && resumeRes.op === 'ui_resume_state' ? resumeRes.state : null
        const queue = recoveryRes && recoveryRes.op === 'recovery_checkpoint_list' ? recoveryRes.queue : state.recoveryQueue
        const upgStatus = statusRes && statusRes.op === 'upgrade_status' ? statusRes.status : state.upgradeStatus
        const userNavigated =
          Boolean(opts?.userNavigated) || (initialActiveId != null && get().activeSessionId !== initialActiveId)

        let restoredCount = 0
        if (resumeState) {
          restoredCount = (resumeState.open_session_ids ?? []).filter((id) => validSessionIds.has(id)).length
          const resumeWatermark =
            resumeState.updated_at_ms != null && resumeState.updated_at_ms > 0
              ? String(resumeState.updated_at_ms)
              : null
          const resumeUnconsumed =
            opts?.restoredVersion != null ||
            !resumeWatermark ||
            resumeWatermark !== readResumeConsumedWatermark()
          if (resumeUnconsumed && !userNavigated) {
            let appliedResume = false
            if (resumeState.active_session_id && validSessionIds.has(resumeState.active_session_id)) {
              appliedResume = true
              if (get().activeSessionId !== resumeState.active_session_id) {
                void get().selectSession(resumeState.active_session_id)
              }
            }
            if (resumeState.split_session_id && validSessionIds.has(resumeState.split_session_id)) {
              appliedResume = true
              if (get().splitLayout === '1x1') get().setSplitLayout('1x2')
              void get().setSplitPaneSession(1, resumeState.split_session_id)
            }
            if ((appliedResume || (state.sessions.length > 0 && Boolean(resumeState.active_session_id))) && resumeWatermark) {
              writeResumeConsumedWatermark(resumeWatermark)
            }
          }
        }

        const failClosedCount = countFailClosedRecoveryEntries(queue)
        const firstNeedsYou =
          state.needsYouEntries.find((e) => e.detail.kind === 'recovery_checkpoint')?.item_id ??
          state.needsYouEntries[0]?.item_id ??
          null
        const committedPhase = upgStatus?.phase.kind === 'committed' ? upgStatus.phase : null
        const committedWatermark = committedPhase
          ? `${committedPhase.active_version}:${committedPhase.committed_at_ms}`
          : null
        const lastAck = committedWatermark ? readAckCommittedWatermark() : null
        let bannerVersion: string | null = null
        if (opts?.restoredVersion != null) {
          bannerVersion = opts.restoredVersion
          if (committedWatermark) writeAckCommittedWatermark(committedWatermark)
        } else if (committedPhase && committedWatermark && committedWatermark !== lastAck) {
          bannerVersion = committedPhase.active_version
          writeAckCommittedWatermark(committedWatermark)
        }

        if (upgStatus) {
          set({ upgradeStatus: upgStatus } as Partial<T>)
          get().syncUpgradeStageFromStatus(upgStatus)
        }
        if (queue) set({ recoveryQueue: queue } as Partial<T>)

        if (bannerVersion != null) {
          set({
            resumeBanner: {
              version: bannerVersion,
              restoredSessionCount: Math.max(restoredCount, validSessionIds.size > 0 ? 1 : 0),
              failClosedCount,
              firstNeedsYouId: firstNeedsYou,
              dismissed: false,
            },
          } as Partial<T>)
        } else {
          set({ resumeBanner: null } as Partial<T>)
        }
      } catch {
        // Non-fatal startup hydration
      }
    },

    dismissResumeBanner: () => {
      set((s) => ({
        resumeBanner: s.resumeBanner ? { ...s.resumeBanner, dismissed: true } : null,
      }) as Partial<T>)
    },

    inspectFailClosedRecovery: () => {
      const targetId =
        get().resumeBanner?.firstNeedsYouId ??
        get().needsYouEntries.find((e) => e.detail.kind === 'recovery_checkpoint')?.item_id ??
        get().needsYouEntries[0]?.item_id ??
        null
      set({ activeView: 'needs-you', highlightedNeedsYouId: targetId } as Partial<T>)
    },

    clearHighlightedNeedsYou: () => set({ highlightedNeedsYouId: null } as Partial<T>),

    restartDaemonSafely: async () => {
      const curStage = get().daemonRestartStage
      if (curStage === 'draining' || curStage === 'restarting') return false
      const client = get().client
      if (!client.restartDaemon) return false
      clearRestartStageTimer()
      const hasActiveTurns = Object.keys(get().liveTurns).length > 0
      if (hasActiveTurns) {
        set({ daemonRestartStage: 'draining' } as Partial<T>)
        await Promise.resolve()
        if (get().client !== client) return false
      }
      get().beginNativePrompt()
      try {
        set({ daemonRestartStage: 'restarting' } as Partial<T>)
        const res = await client.restartDaemon()
        if (get().client !== client) return false
        set({
          daemonRestartStage: 'reconnected',
          daemonPid: res.daemon_pid,
          daemonInstanceEpoch: res.daemon_instance_epoch,
        } as Partial<T>)
        void get().refreshW3Core()
        void get().refreshActiveRuns()
        get().pushToast({ tone: 'ok', text: i18n.t('diagnostics.restartSuccessToast') })
        restartStageTimer = setTimeout(() => {
          restartStageTimer = null
          if (get().client === client) set({ daemonRestartStage: 'idle' } as Partial<T>)
        }, 3_000)
        return res.restarted
      } catch (err) {
        if (get().client !== client) return false
        set({ daemonRestartStage: 'idle' } as Partial<T>)
        const pe = normalizeProtocolError(err)
        if (pe.code !== 'user_cancelled') get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        return false
      } finally {
        get().endNativePrompt()
      }
    },

    resetUpgradeOpsTransient: () => {
      checkSeq += 1
      resumeSeq += 1
      countdownCancelled = false
      downloadSuppressed = false
      lastProgressSample = null
      clearUpgradeTimers()
      clearRestartStageTimer()
      set({
        appUpdateInfo: null,
        appUpdateChecking: false,
        appUpdateProgress: null,
        appUpdateSpeedBps: null,
        appUpdateError: null,
        appUpdateStage: 'idle',
        appUpdateCountdownSec: null,
        appUpdateLaterDismissedVersion: null,
        resumeBanner: null,
        highlightedNeedsYouId: null,
        daemonRestartStage: 'idle',
        daemonPid: null,
      } as unknown as Partial<T>)
    },
  }
}
