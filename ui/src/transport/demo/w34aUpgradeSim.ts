// Wave 3.4A DemoTransport Ed25519 hot-upgrade & daemon lifecycle simulator (<= 260L).
import type {
  AppUpdateAvailability,
  CommandRequest,
  CommandResponse,
  QueryRequest,
  QueryResponse,
  Sha256Hex,
  StreamPayload,
  StreamTopic,
  UiResumeState,
  UpgradeRollbackReason,
  UpgradeStatusSnapshot,
} from '@hexagon/protocol-ts'
import {
  ProtocolErrorException,
  type ApplyAppUpdateRestartArgs,
  type ApplyAppUpdateRestartOutcome,
  type RestartDaemonResult,
} from '../client'
import { demoSha256Hex } from '../demoW3Seed'

export interface W34aUpgradeHost {
  nowMs: () => number
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => void
  getUpgradeStatus?: () => UpgradeStatusSnapshot
  setUpgradeStatus?: (status: UpgradeStatusSnapshot) => void
  bumpDaemonEpoch?: () => number
  onAuditEvent?: (title: string, detail: string, outcome: string) => void
}

const DEFAULT_TARGET_VERSION = '0.3.5'
const DEFAULT_PAYLOAD_BYTES = 18_400_000
const DEFAULT_DIGEST: Sha256Hex = demoSha256Hex('hexagon-release-0.3.5-ed25519')

export class W34aUpgradeSim {
  private readonly host: W34aUpgradeHost
  private availability: AppUpdateAvailability
  private localStatus: UpgradeStatusSnapshot
  private resumeState: UiResumeState
  private preparedTarget: { targetVersion: string; binaryDigest: Sha256Hex } | null = null
  private downloadTimers = new Set<ReturnType<typeof setTimeout>>()
  private daemonPid = 48_210
  private nextDownloadFailure: 'offline' | 'signature_invalid' | null = null
  private nextApplyOutcome: ApplyAppUpdateRestartOutcome | null = null

  constructor(host: W34aUpgradeHost) {
    this.host = host
    const ts = host.nowMs()
    this.localStatus = host.getUpgradeStatus?.() ?? {
      current_version: '0.2.0',
      phase: { kind: 'idle' },
      trial_timeout_ms: 30_000,
      snapshot_precheck: null,
      updated_at_ms: ts,
    }
    this.availability = {
      current_version: this.localStatus.current_version,
      latest_version: DEFAULT_TARGET_VERSION,
      update_available: true,
      release_notes: [
        'One-click Ed25519 hot upgrade with atomic SQLite snapshot rollback',
        'Honest real-time vendor quota headers and built-in hex CLI launcher',
        'Storage governance, redacted audit timeline, and custom slash commands',
      ],
      published_at_ms: ts - 3_600_000,
      payload_bytes: DEFAULT_PAYLOAD_BYTES,
      payload_sha256: DEFAULT_DIGEST,
      min_protocol_version: 1,
      channel: 'stable',
      blocked_rolled_back: false,
      checked_at_ms: ts,
    }
    this.resumeState = {
      active_session_id: null,
      open_session_ids: [],
      split_session_id: null,
      updated_at_ms: ts,
    }
  }

  private getStatus(): UpgradeStatusSnapshot {
    return this.host.getUpgradeStatus ? this.host.getUpgradeStatus() : this.localStatus
  }

  private setStatus(status: UpgradeStatusSnapshot): void {
    this.localStatus = status
    this.host.setUpgradeStatus?.(status)
  }

  private clearDownloadTimers(): void {
    for (const timer of this.downloadTimers) clearTimeout(timer)
    this.downloadTimers.clear()
  }

  dispose(): void {
    this.clearDownloadTimers()
  }

  setNextDownloadFailure(kind: 'offline' | 'signature_invalid' | null): void {
    this.nextDownloadFailure = kind
  }

  setNextApplyOutcome(outcome: ApplyAppUpdateRestartOutcome | null): void {
    this.nextApplyOutcome = outcome
  }

  seedUiResumeState(state: UiResumeState): void {
    this.resumeState = { ...state, open_session_ids: [...(state.open_session_ids ?? [])] }
  }

  seedAvailability(patch: Partial<AppUpdateAvailability>): void {
    this.availability = { ...this.availability, ...patch }
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    if (req.op === 'check_app_update') {
      const status = this.getStatus()
      const checked = {
        ...this.availability,
        current_version: status.current_version,
        checked_at_ms: this.host.nowMs(),
      }
      this.availability = checked
      return { op: 'app_update_info', info: { ...checked, release_notes: [...(checked.release_notes ?? [])] } }
    }
    if (req.op === 'get_ui_resume_state') {
      return {
        op: 'ui_resume_state',
        state: {
          ...this.resumeState,
          open_session_ids: [...(this.resumeState.open_session_ids ?? [])],
        },
      }
    }
    return null
  }

  handleCommand(req: CommandRequest): CommandResponse | null {
    switch (req.op) {
      case 'save_ui_resume_state': {
        const ts = this.host.nowMs()
        this.resumeState = {
          active_session_id: req.state.active_session_id ?? null,
          open_session_ids: [...(req.state.open_session_ids ?? [])].slice(0, 32),
          split_session_id: req.state.split_session_id ?? null,
          updated_at_ms: req.state.updated_at_ms || ts,
        }
        return { op: 'ui_resume_state_saved', updated_at_ms: this.resumeState.updated_at_ms }
      }

      case 'start_app_update_download': {
        this.clearDownloadTimers()
        if (this.nextDownloadFailure === 'offline') {
          this.nextDownloadFailure = null
          throw new ProtocolErrorException({
            code: 'backend_unavailable',
            message: 'Unable to reach update service',
            retryable: true,
            recovery_action: { kind: 'retry' },
          })
        }
        const ts = this.host.nowMs()
        const totalBytes = this.availability.payload_bytes ?? DEFAULT_PAYLOAD_BYTES
        const downloading: UpgradeStatusSnapshot = {
          ...this.getStatus(),
          phase: { kind: 'downloading', target_version: req.target_version, started_at_ms: ts },
          updated_at_ms: ts,
        }
        this.setStatus(downloading)
        this.emitProgress(downloading, Math.round(totalBytes * 0.18), totalBytes)

        const failSig = this.nextDownloadFailure === 'signature_invalid'
        this.nextDownloadFailure = null

        const steps = [0.55, 0.88, 1]
        steps.forEach((ratio, idx) => {
          const timer = setTimeout(() => {
            this.downloadTimers.delete(timer)
            const cur = this.getStatus()
            if (cur.phase.kind !== 'downloading') return
            const now = this.host.nowMs()
            if (ratio < 1) {
              this.emitProgress({ ...cur, updated_at_ms: now }, Math.round(totalBytes * ratio), totalBytes)
              return
            }
            if (failSig) {
              const reason: UpgradeRollbackReason = { kind: 'signature_invalid' }
              const failed: UpgradeStatusSnapshot = {
                ...cur,
                phase: {
                  kind: 'rolled_back',
                  restored_version: cur.current_version,
                  reason,
                  rolled_back_at_ms: now,
                },
                updated_at_ms: now,
              }
              this.setStatus(failed)
              this.emitProgress(failed, totalBytes, totalBytes)
              return
            }
            const staged: UpgradeStatusSnapshot = {
              ...cur,
              phase: {
                kind: 'staged_verified',
                target_version: req.target_version,
                binary_digest: req.expected_sha256,
              },
              snapshot_precheck: {
                verified: true,
                main_db_bytes: 2_457_600,
                required_disk_bytes: 6_144_000,
                available_disk_bytes: 42_949_672_960,
                main_sha256: demoSha256Hex('demo-main-sqlite'),
                has_wal_digest: true,
                has_shm_digest: true,
              },
              updated_at_ms: now,
            }
            this.setStatus(staged)
            this.emitProgress(staged, totalBytes, totalBytes)
          }, (idx + 1) * 180)
          this.downloadTimers.add(timer)
        })
        return { op: 'app_update_download_started', target_version: req.target_version }
      }

      case 'cancel_app_update': {
        this.clearDownloadTimers()
        const ts = this.host.nowMs()
        const idle: UpgradeStatusSnapshot = {
          ...this.getStatus(),
          phase: { kind: 'idle' },
          updated_at_ms: ts,
        }
        this.preparedTarget = null
        this.setStatus(idle)
        this.emitProgress(idle, 0, null)
        return { op: 'app_update_cancelled', status: idle }
      }

      case 'prepare_app_update_restart': {
        const cur = this.getStatus()
        const ts = this.host.nowMs()
        const precheck = cur.snapshot_precheck ?? {
          verified: true,
          main_db_bytes: 2_457_600,
          required_disk_bytes: 6_144_000,
          available_disk_bytes: 42_949_672_960,
          main_sha256: demoSha256Hex('demo-main-sqlite'),
          has_wal_digest: true,
          has_shm_digest: true,
        }
        this.preparedTarget = {
          targetVersion: req.target_version,
          binaryDigest: req.expected_sha256,
        }
        this.setStatus({
          ...cur,
          phase: {
            kind: 'trial_boot',
            target_version: req.target_version,
            trial_started_at_ms: ts,
            activation_gate_ready: true,
          },
          snapshot_precheck: precheck,
          updated_at_ms: ts,
        })
        this.host.onAuditEvent?.(
          `Prepared hot upgrade to v${req.target_version}`,
          'Verified Ed25519 signature and created atomic SQLite snapshot before restart.',
          'prepared',
        )
        return {
          op: 'app_update_restart_prepared',
          target_version: req.target_version,
          binary_digest: req.expected_sha256,
          snapshot_precheck: precheck,
        }
      }

      default:
        return null
    }
  }

  restartDaemon(): RestartDaemonResult {
    this.daemonPid += 7
    const epoch = this.host.bumpDaemonEpoch ? this.host.bumpDaemonEpoch() : Date.now()
    this.host.onAuditEvent?.(
      'Background engine restarted safely',
      `Graceful restart completed cleanly (PID ${this.daemonPid}).`,
      'restarted',
    )
    return { restarted: true, daemon_pid: this.daemonPid, daemon_instance_epoch: epoch }
  }

  applyAppUpdateRestart(args: ApplyAppUpdateRestartArgs): ApplyAppUpdateRestartOutcome {
    const ts = this.host.nowMs()
    if (this.nextApplyOutcome) {
      const out = this.nextApplyOutcome
      this.nextApplyOutcome = null
      if (out.outcome === 'rolled_back') {
        const cur = this.getStatus()
        this.setStatus({
          ...cur,
          phase: {
            kind: 'rolled_back',
            restored_version: cur.current_version,
            reason: { kind: 'trial_failed', detail: out.reason },
            rolled_back_at_ms: ts,
          },
          updated_at_ms: ts,
        })
      }
      return out
    }
    const ver = this.preparedTarget?.targetVersion ?? args.targetVersion
    this.preparedTarget = null
    this.setStatus({
      current_version: ver,
      phase: { kind: 'committed', active_version: ver, committed_at_ms: ts },
      trial_timeout_ms: 30_000,
      snapshot_precheck: this.getStatus().snapshot_precheck ?? null,
      updated_at_ms: ts,
    })
    this.availability = { ...this.availability, current_version: ver, latest_version: ver, update_available: false }
    return { outcome: 'committed', active_version: ver }
  }

  private emitProgress(status: UpgradeStatusSnapshot, downloadedBytes: number, totalBytes: number | null): void {
    this.host.emit((topic) => topic.kind === 'app_update', {
      channel: 'app_update_progress',
      event: {
        status,
        downloaded_bytes: downloadedBytes,
        total_bytes: totalBytes,
        timestamp_ms: this.host.nowMs(),
      },
    })
  }
}
