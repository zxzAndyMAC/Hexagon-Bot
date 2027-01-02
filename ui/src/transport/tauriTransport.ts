// Tauri 2 IPC transport locked with W1B-DESKTOP (msg_0ddba6755512) & W1W-SCOPE alignment:
// - hex_query:               invoke<ServerFrame>('hex_query', { frame })
// - hex_command:             invoke<ServerFrame>('hex_command', { frame })
// - pick_and_bind_workspace: invoke<PickWorkspaceResult>('pick_and_bind_workspace') (zero path args)
// - hex://server-frame:      MUST attach listen() BEFORE calling hex_stream_subscribe
// - hex://workspace-bound:   attached during ensureListenerReady() for native OS drag-and-drop
// - hex_stream_subscribe:    invoke<SubscriptionId>('hex_stream_subscribe', { topic, subscriptionId, sinceSeq? })
// - hex_stream_unsubscribe:  invoke<void>('hex_stream_unsubscribe', { subscriptionId })
// - NEVER listens to undefined events (no hex://connection-state / hex://cua-emergency-stop)
// - NEVER sends host-only bind_workspace_path from renderer (fail-closed unauthorized before IPC)
// - Duplicate subscriptionId pre-check rejects before mutating map or invoking IPC
// - ResyncRequired / daemon_instance_epoch / backend_unavailable isolate old subscription_ids,
//   reload authoritative snapshots, and resubscribe with brand-new never-reused subscription_ids
// - Unsolicited host ServerFrame::Error without subscription_id routes to onHostError (never dropped)
import {
  assertSafeU64,
  createCommandFrame,
  createQueryFrame,
  encodeClientFrame,
  isCommandAckFrame,
  isPongFrame,
  isQueryResultFrame,
  isResyncRequiredFrame,
  isServerErrorFrame,
  isServerFrame,
  isStreamEventFrame,
  type CommandRequest,
  type CommandResponse,
  type CommitDroppedImportRequest,
  type CommitDroppedImportResult,
  type QueryRequest,
  type QueryResponse,
  type SafeU64,
  type ServerFrame,
  type StageDroppedImportResult,
  type StreamTopic,
  type SubscriptionId,
  type VoiceTranscriptionResult,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { isWorkspaceScope } from '@/lib/workspaceScope'
import {
  normalizeProtocolError,
  ProtocolErrorException,
  type ApplyAppUpdateRestartArgs,
  type ApplyAppUpdateRestartOutcome,
  type BackendLoginEventHandlers,
  type BackendLoginSession,
  type CliStatusResult,
  type ConfirmBackendUpdateArgs,
  type ConnectionRecoverySummary,
  type ConnectionStateChangeHandler,
  type ConnectionSupervisorState,
  type DesktopAttachmentBatch,
  type DesktopAttachmentsHandler,
  type DesktopFileActionArgs,
  type DesktopMediaBatchStartedHandler,
  type DesktopNavigateHandler,
  type DesktopNotificationContext,
  type DesktopPickedAttachment,
  type ExportArtifactArgs,
  type ExportArtifactResult,
  type HexClient,
  type HostCommandAckHandler,
  type HostErrorHandler,
  type IdeDropStagedHandler,
  type LocalPreviewFileContext,
  type LocalPreviewFileResult,
  type McpOAuthStartArgs,
  type McpOAuthStartOutcome,
  type NativeDragHoverEvent,
  type NativeDragHoverHandler,
  type PickWorkspaceResult,
  type RecoverySummaryHandler,
  type RestartDaemonResult,
  type ResyncNotice,
  type ResyncSnapshotHandler,
  type ShellPathStatus,
  type SpeechEnrollArgs,
  type SpeechEnrollResult,
  type StagedArtifactPreview,
  type StreamHandlers,
  type StreamSubscriptionHandle,
  type SubscribeOptions,
  type SystemPermissionKind,
  type SystemPermissionRow,
  type SystemWakeEventPayload,
  type ThirdPartyNotices,
  type VoiceBargeInInterruptAck,
  type VoiceBargeInInterruptArgs,
  type VoiceCaptureStarted,
  type VoiceLevelHandler,
  type VoiceStopAndTranscribeArgs,
  type VoiceTtsStateHandler,
  type WorkspaceBoundEventPayload,
  type WorkspaceBoundHandler,
} from './client'
import { ConnectionSupervisor, WAKE_RACE_WINDOW_MS } from './connectionSupervisor'
import { assertCommandChannelAllowed, hasForgedHostReceipt, normalizeCommandForWire } from './nativeCommandRouting'
import { TauriDesktopBridge } from './tauriDesktopBridge'

export interface TauriInvokeOptions {
  headers?: Record<string, string>
}

export type TauriInvokeFn = <T>(
  cmd: string,
  args?: Record<string, unknown>,
  options?: TauriInvokeOptions,
) => Promise<T>
export type TauriUnlistenFn = () => void
export type TauriListenFn = <T>(
  event: string,
  handler: (event: { payload: T }) => void,
) => Promise<TauriUnlistenFn>

export interface TauriBridge {
  invoke: TauriInvokeFn
  listen: TauriListenFn
}

function currentUiLocaleHeader(): string {
  const active = (i18n.resolvedLanguage || i18n.language || '').trim()
  if (active) return active
  if (typeof localStorage !== 'undefined') {
    const stored = localStorage.getItem('hexagon.lang')?.trim()
    if (stored) return stored
  }
  return 'en'
}

function wrapBridgeWithLocaleHeader(bridge: TauriBridge): TauriBridge {
  return {
    listen: bridge.listen,
    invoke: <T>(
      cmd: string,
      args?: Record<string, unknown>,
      options?: TauriInvokeOptions,
    ): Promise<T> =>
      bridge.invoke<T>(cmd, args, {
        ...options,
        headers: {
          ...options?.headers,
          'X-Hexagon-Locale': currentUiLocaleHeader(),
        },
      }),
  }
}

export interface TauriTransportOptions {
  /** Legacy override for tests (`0` disables real timer waits while keeping ConnectionSupervisor FSM active). */
  recoveryPollDelayMs?: number
  /** Maximum `protocol_info` recovery probe attempts before surfacing host error (default 20). */
  maxRecoveryAttempts?: number
  /** Deterministic monotonic clock injection for unit tests (`ConnectionSupervisor`). */
  clock?: () => number
  /** Deterministic RNG injection `[0, 1)` for full-jitter backoff tests. */
  rng?: () => number
  /** Bounded `150ms` wake-race window override for unit tests (default `150`). */
  wakeRaceWindowMs?: number
}

interface SubHandleState {
  currentId: SubscriptionId
  disposed: boolean
  record: SubRecord | null
}

interface SubRecord {
  id: SubscriptionId
  topic: StreamTopic
  handlers: StreamHandlers
  lastSeq: SafeU64 | null
  handleState: SubHandleState
}

interface DetachedSub {
  record: SubRecord
  resumeSeq: SafeU64 | null
}

async function loadDefaultBridge(): Promise<TauriBridge> {
  const [{ invoke }, { listen }] = await Promise.all([
    import('@tauri-apps/api/core'),
    import('@tauri-apps/api/event'),
  ])
  return {
    invoke: invoke as TauriInvokeFn,
    listen: listen as TauriListenFn,
  }
}

const CLIENT_VALIDATED_QUERY_OPS = new Set<QueryRequest['op']>([
  'read_workspace_file_chunk',
  'read_timeline_entry_text_chunk',
  'resolve_workspace_git_remote',
  'fetch_git_hub_failed_check_logs',
  'list_managed_processes',
  'read_managed_process_log',
  'list_managed_ports',
  'get_active_hiring_session',
  'get_speech_config',
  'get_git_working_status',
  'get_git_working_diff',
  'list_git_branches',
  'get_git_commit_log',
  'list_git_stashes',
  'quick_open_files',
  'search_workspace_code',
  'get_workspace_diagnostics',
  'inspect_workspace_entry_for_trash',
])

const CLIENT_VALIDATED_COMMAND_OPS = new Set<CommandRequest['op']>([
  'begin_workspace_file_write',
  'append_workspace_file_chunk',
  'commit_workspace_file_write',
  'create_workspace_entry',
  'rename_workspace_entry',
  'stage_git_paths',
  'unstage_git_paths',
  'apply_git_hunk_index',
  'discard_git_working_paths',
  'create_git_commit',
  'run_git_stash_op',
  'run_git_sync_op',
  'draft_git_commit_intent',
  'switch_git_branch',
  'create_git_branch',
  'write_pty_input',
  'create_git_hub_pull_request',
  'watch_git_hub_pull_request',
  'start_managed_process',
  'stop_managed_process',
  'review_proposed_plan',
  'start_hiring_session',
  'send_interview_turn',
  'swap_hiring_candidate',
  'request_hiring_peer_review',
  'extend_hiring_offer',
  'cancel_hiring_session',
  'update_bot_persona',
  'prepare_speech_credential',
  'save_speech_config',
  'test_speech_route',
  'cancel_voice_synthesis',
  'delete_speech_credential',
])

function isEscalatingPlanApproval(req: CommandRequest): boolean {
  return (
    req.op === 'review_proposed_plan' &&
    req.approved === true &&
    (req.transition_to_mode === 'workspace_auto' || req.transition_to_mode === 'full_autonomy')
  )
}

function validateAdeP0Frame(frame: ReturnType<typeof createQueryFrame> | ReturnType<typeof createCommandFrame>): void {
  const shouldValidate =
    frame.type === 'query'
      ? CLIENT_VALIDATED_QUERY_OPS.has(frame.query.op)
      : CLIENT_VALIDATED_COMMAND_OPS.has(frame.command.op)
  if (!shouldValidate) return
  try {
    encodeClientFrame(frame)
  } catch (err) {
    throw new ProtocolErrorException({
      code: 'validation_failed',
      message: err instanceof Error ? err.message : 'Client frame failed wire validation',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
}

export class TauriTransport implements HexClient {
  readonly mode = 'tauri' as const
  private bridgePromise: Promise<TauriBridge> | null = null
  private injectedBridge?: TauriBridge
  private listenerPromise: Promise<TauriUnlistenFn> | null = null
  private unlistenFn: TauriUnlistenFn | null = null
  private workspaceBoundListenerPromise: Promise<TauriUnlistenFn> | null = null
  private workspaceBoundUnlistenFn: TauriUnlistenFn | null = null
  private systemWakeListenerPromise: Promise<TauriUnlistenFn> | null = null
  private systemWakeUnlistenFn: TauriUnlistenFn | null = null
  private reqCounter = 0
  private subCounter = 0
  private subscriptions = new Map<SubscriptionId, SubRecord>()
  private retiredSubscriptionIds = new Set<SubscriptionId>()
  private uiCommandRequestIds = new Set<string>()
  private inFlightCommandIds = new Set<string>()
  private daemonInstanceEpoch: SafeU64 | null = null
  private resyncHandler: ResyncSnapshotHandler | null = null
  private connectionStateHandler: ConnectionStateChangeHandler | null = null
  private recoverySummaryHandler: RecoverySummaryHandler | null = null
  private hostErrorHandler: HostErrorHandler | null = null
  private hostCommandAckHandler: HostCommandAckHandler | null = null
  private workspaceBoundHandler: WorkspaceBoundHandler | null = null
  private disposed = false
  private inRecovery = false
  private wakeRaceActive = false
  private resyncChain: Promise<void> = Promise.resolve()
  private recoveryQueue: DetachedSub[] = []
  private recoveryScheduled = false
  private recoveryReason = ''
  private disconnectedAtMs: number | null = null
  private disconnectHadUnconfirmedWrites = false
  private disconnectUnconfirmedWriteCount = 0
  private lastWakeEpoch: number | null = null
  private backoffTimer: ReturnType<typeof setTimeout> | null = null
  private backoffWakeResolve: (() => void) | null = null
  private readonly clock: () => number
  private readonly supervisor: ConnectionSupervisor
  private readonly recoveryPollDelayMs: number | undefined
  private readonly maxRecoveryAttempts: number
  private readonly wakeRaceWindowMs: number
  private readonly desktop: TauriDesktopBridge

  constructor(bridge?: TauriBridge, options: TauriTransportOptions = {}) {
    this.injectedBridge = bridge
    this.clock = options.clock ?? (() => Date.now())
    this.supervisor = new ConnectionSupervisor(null, {
      clock: this.clock,
      rng: options.rng,
    })
    this.recoveryPollDelayMs = options.recoveryPollDelayMs
    this.maxRecoveryAttempts = options.maxRecoveryAttempts ?? 20
    this.wakeRaceWindowMs = options.wakeRaceWindowMs ?? WAKE_RACE_WINDOW_MS
    this.desktop = new TauriDesktopBridge(() => this.getBridge())
  }

  setResyncHandler(handler: ResyncSnapshotHandler | null): void {
    this.resyncHandler = handler
  }

  setConnectionStateHandler(handler: ConnectionStateChangeHandler | null): void {
    this.connectionStateHandler = handler
  }

  setRecoverySummaryHandler(handler: RecoverySummaryHandler | null): void {
    this.recoverySummaryHandler = handler
  }

  getConnectionSupervisorState(): ConnectionSupervisorState {
    return this.supervisor.state()
  }

  setHostErrorHandler(handler: HostErrorHandler | null): void {
    this.hostErrorHandler = handler
  }

  setHostCommandAckHandler(handler: HostCommandAckHandler | null): void {
    this.hostCommandAckHandler = handler
  }

  setWorkspaceBoundHandler(handler: WorkspaceBoundHandler | null): void {
    this.workspaceBoundHandler = handler
  }

  setNavigateHandler(handler: DesktopNavigateHandler | null): void {
    this.desktop.setNavigateHandler(handler)
  }

  setAttachmentsHandler(handler: DesktopAttachmentsHandler | null): void {
    this.desktop.setAttachmentsHandler(handler)
  }

  setMediaBatchStartedHandler(handler: DesktopMediaBatchStartedHandler | null): void {
    this.desktop.setMediaBatchStartedHandler(handler)
  }

  /**
   * Ensures core server/workspace/system-wake listeners AND Wave 3.2A desktop listeners (`hex://navigate`,
   * `hex://attachments`, `hex://media-batch-started`) are registered FIRST, then invokes `hex_events_ready({})`.
   */
  async ensureListenerReady(): Promise<void> {
    await Promise.all([
      this.ensureServerFrameListener(),
      this.ensureWorkspaceBoundListener(),
      this.ensureSystemWakeListener(),
      this.desktop.ensureDesktopListenersAndReady(),
    ])
  }

  getDaemonInstanceEpoch(): SafeU64 | null {
    return this.daemonInstanceEpoch
  }

  /** Resolves once all pending resync / backend recovery workflows have settled (useful in tests). */
  async waitForIdle(): Promise<void> {
    if (this.recoveryScheduled) {
      await Promise.resolve()
    }
    await this.resyncChain
  }

  private getBridge(): Promise<TauriBridge> {
    if (this.injectedBridge) {
      if (!this.bridgePromise) {
        this.bridgePromise = Promise.resolve(wrapBridgeWithLocaleHeader(this.injectedBridge))
      }
      return this.bridgePromise
    }
    if (!this.bridgePromise) {
      this.bridgePromise = loadDefaultBridge().then(wrapBridgeWithLocaleHeader)
    }
    return this.bridgePromise
  }

  private nextRequestId(prefix: 'q' | 'c'): string {
    this.reqCounter += 1
    return `${prefix}_${Date.now()}_${this.reqCounter}`
  }

  /** Monotonic, never-reused subscription_id allocator. */
  private nextSubscriptionId(topic: StreamTopic): SubscriptionId {
    let candidate: SubscriptionId
    do {
      this.subCounter += 1
      candidate = `sub_${topic.kind}_${this.subCounter}`
    } while (this.subscriptions.has(candidate) || this.retiredSubscriptionIds.has(candidate))
    return candidate
  }

  /** Listen-before-subscribe iron law: guarantees hex://server-frame is bound before any subscribe call. */
  private async ensureServerFrameListener(): Promise<void> {
    if (this.unlistenFn) return
    if (!this.listenerPromise) {
      this.listenerPromise = (async () => {
        const bridge = await this.getBridge()
        const unlisten = await bridge.listen<ServerFrame>('hex://server-frame', (ev) => {
          this.handleServerFrame(ev.payload)
        })
        this.unlistenFn = unlisten
        return unlisten
      })()
    }
    try {
      await this.listenerPromise
    } catch (err) {
      this.listenerPromise = null
      throw err
    }
  }

  /** Listens for desktop host native drag-and-drop workspace bindings (`hex://workspace-bound`). */
  private async ensureWorkspaceBoundListener(): Promise<void> {
    if (this.workspaceBoundUnlistenFn) return
    if (!this.workspaceBoundListenerPromise) {
      this.workspaceBoundListenerPromise = (async () => {
        const bridge = await this.getBridge()
        const unlisten = await bridge.listen<WorkspaceBoundEventPayload>('hex://workspace-bound', (ev) => {
          if (this.disposed) return
          const payload = ev?.payload as Partial<WorkspaceBoundEventPayload> | null | undefined
          if (payload && isWorkspaceScope(payload.scope)) {
            void this.workspaceBoundHandler?.(payload.scope)
          }
        })
        this.workspaceBoundUnlistenFn = unlisten
        return unlisten
      })()
    }
    try {
      await this.workspaceBoundListenerPromise
    } catch (err) {
      this.workspaceBoundListenerPromise = null
      throw err
    }
  }

  /** P1-6A (`INV-P1BC-12`): Listens for macOS `NSWorkspaceDidWakeNotification` bridged on `hex://system-wake`. */
  private async ensureSystemWakeListener(): Promise<void> {
    if (this.systemWakeUnlistenFn) return
    if (!this.systemWakeListenerPromise) {
      this.systemWakeListenerPromise = (async () => {
        const bridge = await this.getBridge()
        const unlisten = await bridge.listen<SystemWakeEventPayload>('hex://system-wake', (ev) => {
          if (this.disposed) return
          const payload = ev?.payload as Partial<SystemWakeEventPayload> | null | undefined
          if (payload && typeof payload.wake_epoch === 'number') {
            this.handleSystemWake({ wake_epoch: payload.wake_epoch })
          }
        })
        this.systemWakeUnlistenFn = unlisten
        return unlisten
      })()
    }
    try {
      await this.systemWakeListenerPromise
    } catch (err) {
      this.systemWakeListenerPromise = null
      throw err
    }
  }

  private emitConnectionState(): void {
    if (this.disposed) return
    this.connectionStateHandler?.(this.supervisor.state())
  }

  private recordDisconnectTracking(): void {
    if (this.disconnectedAtMs === null) {
      this.disconnectedAtMs = this.clock()
    }
    if (this.inFlightCommandIds.size > 0) {
      this.disconnectHadUnconfirmedWrites = true
      this.disconnectUnconfirmedWriteCount = Math.max(
        this.disconnectUnconfirmedWriteCount,
        this.inFlightCommandIds.size,
      )
    }
  }

  private consumeDisconnectTracking(): {
    downtimeMs: number
    hadUnconfirmedWriteInFlight: boolean
    unconfirmedWriteCount: number
    wakeEpoch: number | null
  } {
    const now = this.clock()
    const downtimeMs = this.disconnectedAtMs !== null ? Math.max(0, now - this.disconnectedAtMs) : 0
    const hadUnconfirmedWriteInFlight =
      this.disconnectHadUnconfirmedWrites || this.inFlightCommandIds.size > 0
    const unconfirmedWriteCount = Math.max(
      this.disconnectUnconfirmedWriteCount,
      this.inFlightCommandIds.size,
    )
    const wakeEpoch = this.lastWakeEpoch
    this.disconnectedAtMs = null
    this.disconnectHadUnconfirmedWrites = false
    this.disconnectUnconfirmedWriteCount = 0
    return { downtimeMs, hadUnconfirmedWriteInFlight, unconfirmedWriteCount, wakeEpoch }
  }

  private interruptBackoffWait(): void {
    if (this.backoffTimer !== null) {
      clearTimeout(this.backoffTimer)
      this.backoffTimer = null
    }
    const resolve = this.backoffWakeResolve
    this.backoffWakeResolve = null
    resolve?.()
  }

  private waitBackoffOrWake(delayMs: number): Promise<void> {
    if (delayMs <= 0 || this.disposed) return Promise.resolve()
    return new Promise((resolve) => {
      const done = () => {
        if (this.backoffTimer !== null) {
          clearTimeout(this.backoffTimer)
          this.backoffTimer = null
        }
        if (this.backoffWakeResolve === done) {
          this.backoffWakeResolve = null
        }
        resolve()
      }
      this.backoffWakeResolve = done
      this.backoffTimer = setTimeout(done, delayMs)
    })
  }

  private async probeProtocolInfo(): Promise<SafeU64> {
    const res = await this.query({ op: 'protocol_info' })
    if (res.op !== 'protocol_info') {
      throw new ProtocolErrorException({
        code: 'invalid_frame',
        message: `Expected protocol_info, received ${res.op}`,
        retryable: true,
        recovery_action: { kind: 'retry' },
      })
    }
    return assertSafeU64(res.info.daemon_instance_epoch, 'daemon_instance_epoch')
  }

  private async raceWakeProbe(): Promise<{ epoch: SafeU64 | null; lastErr: unknown }> {
    let lastErr: unknown = null
    const windowMs = this.recoveryPollDelayMs === 0 ? 0 : this.wakeRaceWindowMs
    const firstAttempt = this.probeProtocolInfo()
      .then((epoch) => ({ ok: true as const, epoch }))
      .catch((err) => {
        lastErr = err
        return { ok: false as const, epoch: null }
      })

    if (windowMs <= 0) {
      const res = await firstAttempt
      return { epoch: res.epoch, lastErr }
    }

    let timeoutHandle: ReturnType<typeof setTimeout> | null = null
    const timedOut = Symbol('wake_race_timeout')
    const winner = await Promise.race([
      firstAttempt,
      new Promise<typeof timedOut>((resolve) => {
        timeoutHandle = setTimeout(() => resolve(timedOut), windowMs)
      }),
    ])
    if (timeoutHandle !== null) {
      clearTimeout(timeoutHandle)
    }
    if (winner !== timedOut && winner.ok) {
      return { epoch: winner.epoch, lastErr: null }
    }
    if (this.disposed) return { epoch: null, lastErr }

    // First probe either failed or exceeded the 150ms wake-race window; perform one fresh dial.
    try {
      const freshEpoch = await this.probeProtocolInfo()
      return { epoch: freshEpoch, lastErr: null }
    } catch (err) {
      return { epoch: null, lastErr: err ?? lastErr }
    }
  }

  /**
   * Handles a `hex://system-wake` notification.
   * Strictly higher `wake_epoch` resets backoff and enters `wake_racing` (`150ms` window),
   * coalescing concurrent triggers single-flight and NEVER replaying in-flight writes.
   */
  handleSystemWake(payload: SystemWakeEventPayload): void {
    if (this.disposed) return
    const wakeEpoch = payload.wake_epoch
    if (!this.supervisor.wake(wakeEpoch, this.clock())) {
      return
    }
    this.lastWakeEpoch = wakeEpoch
    this.emitConnectionState()
    this.recordDisconnectTracking()
    this.interruptBackoffWait()

    // Single-flight coalescing: if recovery or another wake race is already active, do not spawn a storm.
    if (this.inRecovery || this.recoveryScheduled || this.wakeRaceActive) {
      return
    }

    this.wakeRaceActive = true
    this.resyncChain = this.resyncChain.then(async () => {
      try {
        await this.runWakeRace(wakeEpoch)
      } finally {
        this.wakeRaceActive = false
      }
    })
  }

  private async runWakeRace(wakeEpoch: number): Promise<void> {
    if (this.disposed) return
    const ticket = this.supervisor.beginAttempt(this.clock())
    if (!ticket) return

    this.inRecovery = true
    let enterBackoffLoop = false
    try {
      const { epoch: probedEpoch } = await this.raceWakeProbe()
      if (this.disposed) return

      const action = this.supervisor.finish(ticket, probedEpoch, this.clock())
      this.emitConnectionState()

      if (probedEpoch !== null && action !== 'retry') {
        const tracking = this.consumeDisconnectTracking()
        const previousEpoch = this.daemonInstanceEpoch
        this.daemonInstanceEpoch = probedEpoch

        if (previousEpoch !== null && probedEpoch !== previousEpoch) {
          const staleSubs: DetachedSub[] = this.recoveryQueue.splice(0)
          for (const sub of this.subscriptions.values()) {
            this.retiredSubscriptionIds.add(sub.id)
            sub.lastSeq = null
            staleSubs.push({ record: sub, resumeSeq: null })
          }
          this.subscriptions.clear()

          const notice: ResyncNotice = {
            trigger: 'daemon_instance_epoch_changed',
            subscriptionId: staleSubs[0]?.record.id ?? null,
            reason: `daemon_instance_epoch changed across system wake (${previousEpoch} -> ${probedEpoch})`,
            currentHeadSeq: null,
            previousEpoch,
            daemonInstanceEpoch: probedEpoch,
            resumedFromLastSeq: false,
            downtimeMs: tracking.downtimeMs,
            wakeEpoch,
            hadUnconfirmedWriteInFlight: tracking.hadUnconfirmedWriteInFlight,
            unconfirmedWriteCount: tracking.unconfirmedWriteCount,
          }
          this.emitRecoverySummary({
            trigger: 'system_wake',
            resumedFromLastSeq: false,
            previousEpoch,
            daemonInstanceEpoch: probedEpoch,
            downtimeMs: tracking.downtimeMs,
            wakeEpoch,
            hadUnconfirmedWriteInFlight: tracking.hadUnconfirmedWriteInFlight,
            unconfirmedWriteCount: tracking.unconfirmedWriteCount,
            recoveredAtMs: this.clock(),
          })
          try {
            await this.resyncHandler?.(notice)
          } catch (err) {
            this.hostErrorHandler?.(normalizeProtocolError(err), null)
          }
          if (!this.disposed && staleSubs.length > 0) {
            await this.resubscribeBatch(staleSubs, notice, false)
          }
          return
        }

        // Same daemon epoch across wake: resume any detached subs by exact lastSeq (zero dropped frames).
        if (this.recoveryQueue.length > 0) {
          const detached = this.recoveryQueue.splice(0)
          const resumeNotice: ResyncNotice = {
            trigger: 'system_wake',
            subscriptionId: detached[0]?.record.id ?? null,
            reason: `system_wake resumed on same epoch ${probedEpoch}`,
            currentHeadSeq: null,
            previousEpoch,
            daemonInstanceEpoch: probedEpoch,
            resumedFromLastSeq: true,
            downtimeMs: tracking.downtimeMs,
            wakeEpoch,
            hadUnconfirmedWriteInFlight: tracking.hadUnconfirmedWriteInFlight,
            unconfirmedWriteCount: tracking.unconfirmedWriteCount,
          }
          await this.resubscribeBatch(detached, resumeNotice, true)
        }
        if (tracking.hadUnconfirmedWriteInFlight) {
          this.emitRecoverySummary({
            trigger: 'system_wake',
            resumedFromLastSeq: true,
            previousEpoch,
            daemonInstanceEpoch: probedEpoch,
            downtimeMs: tracking.downtimeMs,
            wakeEpoch,
            hadUnconfirmedWriteInFlight: true,
            unconfirmedWriteCount: tracking.unconfirmedWriteCount,
            recoveredAtMs: this.clock(),
          })
        }
        return
      }

      // Wake probe failed: detach active streams preserving their exact lastSeq and enter backoff loop.
      for (const sub of this.subscriptions.values()) {
        const savedSeq = sub.lastSeq
        this.retiredSubscriptionIds.add(sub.id)
        sub.lastSeq = null
        this.recoveryQueue.push({ record: sub, resumeSeq: savedSeq })
      }
      this.subscriptions.clear()
      this.recoveryReason = 'System wake probe failed'
      enterBackoffLoop = this.recoveryQueue.length > 0
    } finally {
      this.inRecovery = false
    }

    if (enterBackoffLoop && !this.disposed) {
      await this.runBackendRecovery()
    }
  }

  private emitRecoverySummary(summary: ConnectionRecoverySummary): void {
    if (this.disposed) return
    this.recoverySummaryHandler?.(summary)
  }

  private handleServerFrame(frame: unknown): void {
    if (this.disposed || !isServerFrame(frame)) return

    if (isStreamEventFrame(frame)) {
      // O(1) drop for any late frame carrying an invalidated/unknown subscription_id.
      const record = this.subscriptions.get(frame.subscription_id)
      if (!record) return

      const epoch = assertSafeU64(frame.daemon_instance_epoch, 'daemon_instance_epoch')
      const seq = assertSafeU64(frame.seq, 'seq')

      if (this.daemonInstanceEpoch === null) {
        this.daemonInstanceEpoch = epoch
        this.supervisor.setConnectedEpoch(epoch)
      } else if (epoch !== this.daemonInstanceEpoch) {
        const previousEpoch = this.daemonInstanceEpoch
        this.daemonInstanceEpoch = epoch
        this.supervisor.setConnectedEpoch(epoch)
        const hadWrites = this.inFlightCommandIds.size > 0
        const writeCount = this.inFlightCommandIds.size
        this.triggerResync({
          trigger: 'daemon_instance_epoch_changed',
          subscriptionId: frame.subscription_id,
          reason: `daemon_instance_epoch changed (${previousEpoch} -> ${epoch})`,
          currentHeadSeq: null,
          previousEpoch,
          daemonInstanceEpoch: epoch,
          resumedFromLastSeq: false,
          downtimeMs: 0,
          wakeEpoch: this.lastWakeEpoch,
          hadUnconfirmedWriteInFlight: hadWrites,
          unconfirmedWriteCount: writeCount,
        })
        return
      }

      // Idempotent deduplication: ignore replayed or out-of-order seq <= lastSeq.
      if (record.lastSeq !== null && seq <= record.lastSeq) return
      record.lastSeq = seq
      record.handlers.onEvent(frame.payload, seq)
      if (frame.payload.channel === 'pty_output' && frame.payload.event.kind === 'exited') {
        const subId = frame.subscription_id
        if (this.subscriptions.get(subId) === record) {
          this.subscriptions.delete(subId)
        }
        this.retiredSubscriptionIds.add(subId)
        record.handleState.disposed = true
        record.handleState.record = null
        void this.getBridge()
          .then((bridge) => bridge.invoke<void>('hex_stream_unsubscribe', { subscriptionId: subId }))
          .catch(() => {})
      }
      return
    }

    if (isResyncRequiredFrame(frame)) {
      // O(1) drop for late ResyncRequired targeting an already invalidated or disposed subscription_id.
      const targetSub = this.subscriptions.get(frame.subscription_id)
      if (!targetSub || targetSub.handleState.disposed) return
      const headSeq = assertSafeU64(frame.current_head_seq, 'current_head_seq')
      this.triggerScopedResync(targetSub, headSeq, frame.reason)
      return
    }

    if (isPongFrame(frame)) {
      const epoch = assertSafeU64(frame.daemon_instance_epoch, 'daemon_instance_epoch')
      if (this.daemonInstanceEpoch === null) {
        this.daemonInstanceEpoch = epoch
        this.supervisor.setConnectedEpoch(epoch)
      } else if (epoch !== this.daemonInstanceEpoch) {
        const previousEpoch = this.daemonInstanceEpoch
        this.daemonInstanceEpoch = epoch
        this.supervisor.setConnectedEpoch(epoch)
        if (this.subscriptions.size > 0) {
          this.triggerResync({
            trigger: 'daemon_instance_epoch_changed',
            subscriptionId: null,
            reason: `daemon_instance_epoch changed via pong (${previousEpoch} -> ${epoch})`,
            currentHeadSeq: null,
            previousEpoch,
            daemonInstanceEpoch: epoch,
            resumedFromLastSeq: false,
            downtimeMs: 0,
            wakeEpoch: this.lastWakeEpoch,
            hadUnconfirmedWriteInFlight: this.inFlightCommandIds.size > 0,
            unconfirmedWriteCount: this.inFlightCommandIds.size,
          })
        }
      }
      return
    }

    if (isServerErrorFrame(frame)) {
      if (frame.subscription_id) {
        // O(1) drop for late Error targeting an invalidated/unknown subscription_id.
        const record = this.subscriptions.get(frame.subscription_id)
        if (!record) return

        // Local disconnect / daemon invalidation: immediately detach old subscription & enter supervisor recovery.
        if (frame.error.code === 'backend_unavailable') {
          const savedLastSeq = record.lastSeq
          this.subscriptions.delete(frame.subscription_id)
          this.retiredSubscriptionIds.add(frame.subscription_id)
          record.lastSeq = null
          this.recoveryQueue.push({ record, resumeSeq: savedLastSeq })
          this.recoveryReason = frame.error.message
          this.recordDisconnectTracking()
          if (this.supervisor.disconnected(this.clock())) {
            this.emitConnectionState()
          }
          this.scheduleBackendRecovery()
          return
        }

        record.handlers.onError?.(frame.error)
        return
      }

      // Unsolicited host alert without subscription_id (e.g. global shortcut registration failure).
      // NEVER silently drop — always route to hostErrorHandler.
      this.hostErrorHandler?.(frame.error, frame.request_id ?? null)
      return
    }

    if (isCommandAckFrame(frame)) {
      // Host-pushed CommandAck (e.g. native Shift+Cmd+. global hotkey EmergencyStopCua(None)):
      // skip request_ids initiated by UI `hex_command` to prevent duplicate consumption with invoke Promise.
      if (this.uiCommandRequestIds.has(frame.request_id)) {
        return
      }
      this.hostCommandAckHandler?.(frame.result, frame.request_id)
    }
  }

  /**
   * V418 (§3): Scoped single-subscription resync for same-epoch `ServerFrame::ResyncRequired`.
   * Tears down and resubscribes ONLY `targetSub`, leaving all healthy sibling streams untouched.
   */
  private triggerScopedResync(targetSub: SubRecord, headSeq: SafeU64, reason: string): void {
    this.subscriptions.delete(targetSub.id)
    this.retiredSubscriptionIds.add(targetSub.id)
    targetSub.lastSeq = null

    const notice: ResyncNotice = {
      trigger: 'resync_required',
      subscriptionId: targetSub.id,
      topic: targetSub.topic,
      reason,
      currentHeadSeq: headSeq,
      previousEpoch: this.daemonInstanceEpoch,
      daemonInstanceEpoch: this.daemonInstanceEpoch,
    }

    this.resyncChain = this.resyncChain.then(async () => {
      if (this.disposed) return
      const bridge = await this.getBridge().catch(() => null)
      if (bridge) {
        await bridge
          .invoke<void>('hex_stream_unsubscribe', { subscriptionId: targetSub.id })
          .catch(() => {})
      }

      if (this.disposed) return
      this.inRecovery = true
      try {
        await this.resyncHandler?.(notice)
      } catch (err) {
        this.hostErrorHandler?.(normalizeProtocolError(err), null)
      } finally {
        this.inRecovery = false
      }

      if (this.disposed || targetSub.handleState.disposed) return
      await this.resubscribeBatch([{ record: targetSub, resumeSeq: null }], notice, false)
    })
  }

  /**
   * Step 1 (synchronous): immediately invalidate & clear all active old subscription_ids and lastSeq cursors
   * so late-arriving frames in the JS event queue are 100% dropped.
   * Step 2 (async): fetch authoritative snapshots via `resyncHandler`.
   * Step 3 (async): allocate brand-new unique subscription_ids and resubscribe via `hex_stream_subscribe`.
   */
  private triggerResync(notice: ResyncNotice): void {
    const preserveSiblings = notice.trigger === 'resync_required'
    const previousSubs: DetachedSub[] = [...this.subscriptions.values()].map((sub) => {
      this.retiredSubscriptionIds.add(sub.id)
      const savedLastSeq = preserveSiblings && sub.id !== notice.subscriptionId ? sub.lastSeq : null
      sub.lastSeq = null
      return { record: sub, resumeSeq: savedLastSeq }
    })
    this.subscriptions.clear()

    if (notice.trigger === 'daemon_instance_epoch_changed') {
      this.emitRecoverySummary({
        trigger: 'daemon_instance_epoch_changed',
        resumedFromLastSeq: false,
        previousEpoch: notice.previousEpoch,
        daemonInstanceEpoch: notice.daemonInstanceEpoch,
        downtimeMs: notice.downtimeMs ?? 0,
        wakeEpoch: notice.wakeEpoch ?? null,
        hadUnconfirmedWriteInFlight: Boolean(notice.hadUnconfirmedWriteInFlight),
        unconfirmedWriteCount: notice.unconfirmedWriteCount ?? 0,
        recoveredAtMs: this.clock(),
      })
    }

    this.resyncChain = this.resyncChain.then(async () => {
      if (this.disposed) return
      const bridge = await this.getBridge().catch(() => null)
      if (bridge && previousSubs.length > 0) {
        await Promise.allSettled(
          previousSubs.map((item) =>
            bridge.invoke<void>('hex_stream_unsubscribe', { subscriptionId: item.record.id }),
          ),
        )
      }

      if (this.disposed) return
      this.inRecovery = true
      try {
        await this.resyncHandler?.(notice)
      } catch (err) {
        this.hostErrorHandler?.(normalizeProtocolError(err), null)
      } finally {
        this.inRecovery = false
      }

      if (this.disposed) return
      await this.resubscribeBatch(previousSubs, notice, preserveSiblings)
    })
  }

  /** Coalesces per-subscription `backend_unavailable` disconnects and recovers via `ConnectionSupervisor`. */
  private scheduleBackendRecovery(): void {
    if (this.recoveryScheduled || this.disposed) return
    this.recoveryScheduled = true
    queueMicrotask(() => {
      this.recoveryScheduled = false
      if (this.disposed) {
        this.recoveryQueue = []
        return
      }
      this.resyncChain = this.resyncChain.then(async () => {
        await this.runBackendRecovery()
      })
    })
  }

  private async runBackendRecovery(): Promise<void> {
    if (this.disposed) return
    const detached = this.recoveryQueue.splice(0)
    if (detached.length === 0) return

    this.inRecovery = true
    try {
      let recoveredEpoch: SafeU64 | null = null
      let lastProbeErr: unknown = null
      let observedWakeEpoch = this.supervisor.wakeEpoch()

      if (this.supervisor.state().kind === 'connected') {
        this.supervisor.disconnected(this.clock())
        this.emitConnectionState()
      }

      for (let attempt = 0; attempt < this.maxRecoveryAttempts; attempt += 1) {
        if (this.disposed) return

        // Reset attempt budget if a strictly newer system wake interrupted backoff.
        const currentWakeEpoch = this.supervisor.wakeEpoch()
        if (currentWakeEpoch > observedWakeEpoch) {
          observedWakeEpoch = currentWakeEpoch
          attempt = 0
        }

        const supState = this.supervisor.state()
        if (supState.kind === 'stopped') return

        if (supState.kind === 'backoff_wait' && attempt > 0) {
          const waitMs =
            this.recoveryPollDelayMs === 0
              ? 0
              : Math.max(0, supState.next_delay_ms)
          if (waitMs > 0) {
            await this.waitBackoffOrWake(waitMs)
            if (this.disposed) return
          }
        }

        const nowForAttempt =
          this.recoveryPollDelayMs === 0 || attempt === 0
            ? Math.max(this.clock(), this.supervisor.dueMs())
            : Math.max(this.clock(), this.supervisor.dueMs())
        const ticket = this.supervisor.beginAttempt(nowForAttempt)
        if (!ticket) {
          continue
        }

        const isWakeRacing = this.supervisor.state().kind === 'wake_racing'
        try {
          const epoch = isWakeRacing
            ? await this.raceWakeProbe().then((r) => {
                if (r.epoch === null) throw r.lastErr ?? new Error('Wake race probe failed')
                return r.epoch
              })
            : await this.probeProtocolInfo()
          if (this.disposed) return
          this.supervisor.finish(ticket, epoch, this.clock())
          this.emitConnectionState()
          recoveredEpoch = epoch
          break
        } catch (err) {
          lastProbeErr = err
          if (this.disposed) return
          this.supervisor.finish(ticket, null, this.clock())
          this.emitConnectionState()
        }
      }

      if (this.disposed) return
      if (recoveredEpoch === null) {
        this.consumeDisconnectTracking()
        this.hostErrorHandler?.(
          normalizeProtocolError(
            lastProbeErr ?? {
              code: 'backend_unavailable',
              message: this.recoveryReason || 'Daemon unavailable during stream recovery',
              retryable: true,
              recovery_action: { kind: 'retry' },
            },
          ),
          null,
        )
        return
      }

      // Absorb any additional subscriptions detached while probing.
      if (this.recoveryQueue.length > 0) {
        detached.push(...this.recoveryQueue.splice(0))
      }

      const tracking = this.consumeDisconnectTracking()
      const previousEpoch = this.daemonInstanceEpoch
      this.daemonInstanceEpoch = recoveredEpoch

      // Same daemon_instance_epoch: resume active streams directly from each subscription's exact lastSeq.
      if (previousEpoch !== null && recoveredEpoch === previousEpoch) {
        const resumeNotice: ResyncNotice = {
          trigger: 'backend_unavailable',
          subscriptionId: detached[0]?.record.id ?? null,
          reason: this.recoveryReason || 'backend_unavailable',
          currentHeadSeq: null,
          previousEpoch,
          daemonInstanceEpoch: recoveredEpoch,
          resumedFromLastSeq: true,
          downtimeMs: tracking.downtimeMs,
          wakeEpoch: tracking.wakeEpoch,
          hadUnconfirmedWriteInFlight: tracking.hadUnconfirmedWriteInFlight,
          unconfirmedWriteCount: tracking.unconfirmedWriteCount,
        }
        if (tracking.hadUnconfirmedWriteInFlight) {
          this.emitRecoverySummary({
            trigger: 'backend_unavailable',
            resumedFromLastSeq: true,
            previousEpoch,
            daemonInstanceEpoch: recoveredEpoch,
            downtimeMs: tracking.downtimeMs,
            wakeEpoch: tracking.wakeEpoch,
            hadUnconfirmedWriteInFlight: true,
            unconfirmedWriteCount: tracking.unconfirmedWriteCount,
            recoveredAtMs: this.clock(),
          })
        }
        await this.resubscribeBatch(detached, resumeNotice, true)
        return
      }

      // Changed (or previously unknown) daemon_instance_epoch: invalidate remaining old-epoch subs,
      // emit cross-disconnect recovery summary, run full ResyncSnapshot, and resubscribe fresh.
      if (previousEpoch !== null && recoveredEpoch !== previousEpoch && this.subscriptions.size > 0) {
        for (const stale of this.subscriptions.values()) {
          this.retiredSubscriptionIds.add(stale.id)
          stale.lastSeq = null
          detached.push({ record: stale, resumeSeq: null })
        }
        this.subscriptions.clear()
      }

      const notice: ResyncNotice = {
        trigger: 'backend_unavailable',
        subscriptionId: detached[0]?.record.id ?? null,
        reason: this.recoveryReason || 'backend_unavailable',
        currentHeadSeq: null,
        previousEpoch,
        daemonInstanceEpoch: recoveredEpoch,
        resumedFromLastSeq: false,
        downtimeMs: tracking.downtimeMs,
        wakeEpoch: tracking.wakeEpoch,
        hadUnconfirmedWriteInFlight: tracking.hadUnconfirmedWriteInFlight,
        unconfirmedWriteCount: tracking.unconfirmedWriteCount,
      }

      if (
        (previousEpoch !== null && recoveredEpoch !== previousEpoch) ||
        tracking.hadUnconfirmedWriteInFlight
      ) {
        this.emitRecoverySummary({
          trigger: 'backend_unavailable',
          resumedFromLastSeq: false,
          previousEpoch,
          daemonInstanceEpoch: recoveredEpoch,
          downtimeMs: tracking.downtimeMs,
          wakeEpoch: tracking.wakeEpoch,
          hadUnconfirmedWriteInFlight: tracking.hadUnconfirmedWriteInFlight,
          unconfirmedWriteCount: tracking.unconfirmedWriteCount,
          recoveredAtMs: this.clock(),
        })
      }

      try {
        await this.resyncHandler?.(notice)
      } catch (err) {
        this.hostErrorHandler?.(normalizeProtocolError(err), null)
      }

      if (this.disposed) return
      await this.resubscribeBatch(detached, notice, false)
    } finally {
      this.inRecovery = false
    }
  }

  private async resubscribeBatch(
    previousSubs: DetachedSub[],
    notice: ResyncNotice,
    preserveLastSeq: boolean,
  ): Promise<void> {
    if (previousSubs.length === 0 || this.disposed) return
    await this.ensureServerFrameListener()
    const bridge = await this.getBridge()

    for (const item of previousSubs) {
      const prev = item.record
      if (this.disposed || prev.handleState.disposed) continue

      const nextId = this.nextSubscriptionId(prev.topic)
      // Active running SessionTimeline self-resync forces full wire_log replay (`sinceSeq: undefined`).
      // Same-instance ResyncRequired otherwise resumes ONLY the triggering subscription from `current_head_seq`.
      // Same-epoch reconnect resumes every subscription from its exact `resumeSeq` (`lastSeq`).
      // Epoch change or unknown-epoch recovery MUST omit `sinceSeq` (`undefined`).
      const forceFullReplay =
        prev.topic.kind === 'session_timeline' && Boolean(notice.forceReplayFromStart)
      const sinceSeq = forceFullReplay
        ? undefined
        : notice.trigger === 'resync_required' &&
            notice.subscriptionId === prev.id &&
            notice.currentHeadSeq !== null
          ? assertSafeU64(notice.currentHeadSeq, 'current_head_seq')
          : preserveLastSeq && item.resumeSeq !== null
            ? assertSafeU64(item.resumeSeq, 'last_seq')
            : undefined

      const freshRecord: SubRecord = {
        id: nextId,
        topic: prev.topic,
        handlers: prev.handlers,
        lastSeq: sinceSeq ?? null,
        handleState: prev.handleState,
      }
      prev.handleState.currentId = nextId
      prev.handleState.record = freshRecord
      this.subscriptions.set(nextId, freshRecord)

      const args: Record<string, unknown> = {
        topic: prev.topic,
        subscriptionId: nextId,
      }
      if (sinceSeq !== undefined) {
        args.sinceSeq = sinceSeq
      }

      try {
        const confirmedId = await bridge.invoke<SubscriptionId>('hex_stream_subscribe', args)
        const finalId = confirmedId || nextId
        if (finalId !== nextId) {
          this.subscriptions.delete(nextId)
          freshRecord.id = finalId
          prev.handleState.currentId = finalId
          this.subscriptions.set(finalId, freshRecord)
        }
      } catch (err) {
        this.subscriptions.delete(nextId)
        prev.handlers.onError?.(normalizeProtocolError(err))
      }
    }
  }

  async query(req: QueryRequest): Promise<QueryResponse> {
    const bridge = await this.getBridge()
    const frame = createQueryFrame(this.nextRequestId('q'), req)
    validateAdeP0Frame(frame)
    try {
      const res = await bridge.invoke<ServerFrame>('hex_query', { frame })
      if (!isServerFrame(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Received malformed ServerFrame from hex_query',
          retryable: true,
          recovery_action: { kind: 'retry' },
        })
      }
      if (isServerErrorFrame(res)) {
        throw new ProtocolErrorException(res.error)
      }
      if (!isQueryResultFrame(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: `Expected query_result frame, received ${res.type}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }

      if (res.result.op === 'protocol_info' && !this.inRecovery) {
        const epoch = assertSafeU64(res.result.info.daemon_instance_epoch, 'daemon_instance_epoch')
        if (this.daemonInstanceEpoch === null) {
          this.daemonInstanceEpoch = epoch
          this.supervisor.setConnectedEpoch(epoch)
        } else if (epoch !== this.daemonInstanceEpoch) {
          const previousEpoch = this.daemonInstanceEpoch
          this.daemonInstanceEpoch = epoch
          this.supervisor.setConnectedEpoch(epoch)
          if (this.subscriptions.size > 0) {
            this.triggerResync({
              trigger: 'daemon_instance_epoch_changed',
              subscriptionId: null,
              reason: `daemon_instance_epoch changed via protocol_info (${previousEpoch} -> ${epoch})`,
              currentHeadSeq: null,
              previousEpoch,
              daemonInstanceEpoch: epoch,
              resumedFromLastSeq: false,
              downtimeMs: 0,
              wakeEpoch: this.lastWakeEpoch,
              hadUnconfirmedWriteInFlight: this.inFlightCommandIds.size > 0,
              unconfirmedWriteCount: this.inFlightCommandIds.size,
            })
          }
        }
      }

      return res.result
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async pickAndBindWorkspace(): Promise<PickWorkspaceResult> {
    const bridge = await this.getBridge()
    try {
      // Security boundary (D04 / W1-02): renderer passes ZERO path arguments; host opens the
      // native folder picker and asks hex-daemon to canonicalize & mint the authoritative scope.
      const res = await bridge.invoke<unknown>('pick_and_bind_workspace')
      if (res && typeof res === 'object') {
        const candidate = res as { status?: unknown; scope?: unknown }
        if (candidate.status === 'cancelled') {
          return { status: 'cancelled' }
        }
        if (candidate.status === 'bound' && isWorkspaceScope(candidate.scope)) {
          return { status: 'bound', scope: candidate.scope }
        }
      }
      throw new ProtocolErrorException({
        code: 'invalid_frame',
        message: 'Received malformed response from pick_and_bind_workspace',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  private trackUiRequestId(requestId: string): void {
    this.uiCommandRequestIds.add(requestId)
    if (this.uiCommandRequestIds.size > 1000) {
      const oldest = this.uiCommandRequestIds.values().next().value
      if (oldest) this.uiCommandRequestIds.delete(oldest)
    }
  }

  private unwrapCommandAck(res: unknown, invokeName: string, expectedRequestId?: string): CommandResponse {
    if (!isServerFrame(res)) {
      throw new ProtocolErrorException({
        code: 'invalid_frame',
        message: `Received malformed ServerFrame from ${invokeName}`,
        retryable: true,
        recovery_action: { kind: 'retry' },
      })
    }
    if (isServerErrorFrame(res)) {
      throw new ProtocolErrorException(res.error)
    }
    if (!isCommandAckFrame(res)) {
      throw new ProtocolErrorException({
        code: 'invalid_frame',
        message: `Expected command_ack frame, received ${res.type}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (expectedRequestId !== undefined && res.request_id !== expectedRequestId) {
      throw new ProtocolErrorException({
        code: 'invalid_frame',
        message: `Mismatched request_id echoed from ${invokeName}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    return res.result
  }

  async command(req: CommandRequest): Promise<CommandResponse> {
    if (req.op === 'start_mcp_oauth') {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'start_mcp_oauth must be initiated via hex_mcp_oauth_start',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (req.op === 'create_git_hub_pull_request' || isEscalatingPlanApproval(req)) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: `Command "${req.op}" requires hex_native_command`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    // Fail-closed security boundary: validate prohibited ops, native-only ops, and zero forged host receipts.
    assertCommandChannelAllowed('hex_command', req)
    const sanitizedReq = normalizeCommandForWire(req)

    const bridge = await this.getBridge()
    const requestId = this.nextRequestId('c')
    // Record UI-initiated request_id BEFORE invoke so any matching broadcast CommandAck is not double-consumed.
    this.trackUiRequestId(requestId)
    const frame = createCommandFrame(requestId, sanitizedReq)
    validateAdeP0Frame(frame)
    // Track active write commands strictly for unknown-outcome surfacing; NEVER replay across reconnect!
    this.inFlightCommandIds.add(requestId)
    try {
      const res = await bridge.invoke<ServerFrame>('hex_command', { frame })
      return this.unwrapCommandAck(res, 'hex_command')
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    } finally {
      this.inFlightCommandIds.delete(requestId)
    }
  }

  async nativeCommand(req: CommandRequest): Promise<CommandResponse> {
    let sanitizedReq: CommandRequest
    if (req.op === 'create_git_hub_pull_request' || req.op === 'review_proposed_plan') {
      if (hasForgedHostReceipt(req)) {
        throw new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Renderer MUST NOT supply forged host receipt IDs on hex_native_command',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      sanitizedReq = { ...req, host_approval_receipt_id: null }
    } else {
      assertCommandChannelAllowed('hex_native_command', req)
      sanitizedReq = normalizeCommandForWire(req)
    }

    const bridge = await this.getBridge()
    const requestId = this.nextRequestId('c')
    this.trackUiRequestId(requestId)
    const frame = createCommandFrame(requestId, sanitizedReq)
    validateAdeP0Frame(frame)
    this.inFlightCommandIds.add(requestId)
    try {
      const res = await bridge.invoke<ServerFrame>('hex_native_command', { frame })
      return this.unwrapCommandAck(res, 'hex_native_command')
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    } finally {
      this.inFlightCommandIds.delete(requestId)
    }
  }

  async confirmBackendUpdate(args: ConfirmBackendUpdateArgs): Promise<CommandResponse> {
    const bridge = await this.getBridge()
    const requestId = this.nextRequestId('c')
    this.trackUiRequestId(requestId)
    try {
      // Exact camelCase contract with crates/hex-desktop/src/approval.rs::Update (deny_unknown_fields).
      const res = await bridge.invoke<ServerFrame>('hex_confirm_backend_update', {
        requestId,
        planId: args.planId,
        expectedPin: args.expectedPin,
      })
      return this.unwrapCommandAck(res, 'hex_confirm_backend_update', requestId)
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  cliStatus(): Promise<CliStatusResult> {
    return this.desktop.cliStatus()
  }

  installCli(): Promise<CliStatusResult> {
    return this.desktop.installCli()
  }

  enableNotifications(): Promise<boolean> {
    return this.desktop.enableNotifications()
  }

  pickComposerAttachments(sessionId: string): Promise<DesktopAttachmentBatch> {
    return this.desktop.pickComposerAttachments(sessionId)
  }

  pasteComposerImage(sessionId: string): Promise<DesktopAttachmentBatch> {
    return this.desktop.pasteComposerImage(sessionId)
  }

  pickAvatarImage(): Promise<DesktopPickedAttachment> {
    return this.desktop.pickAvatarImage()
  }

  cancelMediaBatch(batchId: string): Promise<void> {
    return this.desktop.cancelMediaBatch(batchId)
  }

  revealInFinder(args: DesktopFileActionArgs): Promise<void> {
    return this.desktop.revealInFinder(args)
  }

  openWith(args: DesktopFileActionArgs): Promise<void> {
    return this.desktop.openWith(args)
  }

  openInEditor(args: DesktopFileActionArgs): Promise<void> {
    return this.desktop.openInEditor(args)
  }

  openInTerminal(args: DesktopFileActionArgs): Promise<void> {
    return this.desktop.openInTerminal(args)
  }

  async trashWorkspaceEntry(args: DesktopFileActionArgs): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('trash_workspace_entry', {
        sessionId: args.sessionId,
        scopeId: args.scopeId,
        relPath: args.relPath,
      })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async commitDroppedImport(req: CommitDroppedImportRequest): Promise<CommitDroppedImportResult> {
    const bridge = await this.getBridge()
    try {
      return await bridge.invoke<CommitDroppedImportResult>('commit_dropped_import', {
        batchId: req.batch_id,
        sessionId: req.session_id,
        scopeId: req.scope_id,
        defaultAction: req.default_action ?? null,
        overrides: req.overrides ?? [],
      })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async subscribeNativeDragHover(handler: NativeDragHoverHandler): Promise<() => void> {
    const bridge = await this.getBridge()
    return bridge.listen<NativeDragHoverEvent>('hex://native-drag-hover', (ev) => {
      if (this.disposed) return
      const payload = ev?.payload as Partial<NativeDragHoverEvent> | null | undefined
      if (
        payload &&
        (payload.phase === 'enter' || payload.phase === 'over' || payload.phase === 'leave') &&
        typeof payload.x === 'number' &&
        Number.isFinite(payload.x) &&
        typeof payload.y === 'number' &&
        Number.isFinite(payload.y)
      ) {
        handler({ phase: payload.phase, x: payload.x, y: payload.y })
      }
    })
  }

  async subscribeIdeDropStaged(handler: IdeDropStagedHandler): Promise<() => void> {
    const bridge = await this.getBridge()
    return bridge.listen<StageDroppedImportResult>('hex://ide-drop-staged', (ev) => {
      if (this.disposed) return
      const payload = ev?.payload as Partial<StageDroppedImportResult> | null | undefined
      if (
        payload &&
        typeof payload.batch_id === 'string' &&
        typeof payload.session_id === 'string' &&
        typeof payload.scope_id === 'string'
      ) {
        handler(payload as StageDroppedImportResult)
      }
    })
  }

  restartDaemon(): Promise<RestartDaemonResult> {
    return this.desktop.restartDaemon()
  }

  applyAppUpdateRestart(args: ApplyAppUpdateRestartArgs): Promise<ApplyAppUpdateRestartOutcome> {
    return this.desktop.applyAppUpdateRestart(args)
  }

  readThirdPartyNotices(): Promise<ThirdPartyNotices> {
    return this.desktop.readThirdPartyNotices()
  }

  setNotificationContext(ctx: DesktopNotificationContext): Promise<void> {
    return this.desktop.setNotificationContext(ctx)
  }

  getSystemPermissionsStatus(): Promise<SystemPermissionRow[]> {
    return this.desktop.getSystemPermissionsStatus()
  }

  requestSystemPermission(kind: SystemPermissionKind): Promise<SystemPermissionRow> {
    return this.desktop.requestSystemPermission(kind)
  }

  openSystemPermissionSettings(kind: SystemPermissionKind): Promise<void> {
    return this.desktop.openSystemPermissionSettings(kind)
  }

  getShellPathStatus(): Promise<ShellPathStatus> {
    return this.desktop.getShellPathStatus()
  }

  startBackendLogin(backendId: string): Promise<BackendLoginSession> {
    return this.desktop.startBackendLogin(backendId)
  }

  writeBackendLogin(sessionId: string, input: string): Promise<void> {
    return this.desktop.writeBackendLogin(sessionId, input)
  }

  closeBackendLogin(sessionId: string): Promise<void> {
    return this.desktop.closeBackendLogin(sessionId)
  }

  subscribeBackendLoginEvents(handlers: BackendLoginEventHandlers): Promise<() => void> {
    return this.desktop.subscribeBackendLoginEvents(handlers)
  }

  openExternalHttps(url: string): Promise<void> {
    return this.desktop.openExternalHttps(url)
  }

  async startMcpOAuth(args: McpOAuthStartArgs): Promise<McpOAuthStartOutcome> {
    const bridge = await this.getBridge()
    try {
      return await bridge.invoke<McpOAuthStartOutcome>('hex_mcp_oauth_start', {
        serverId: args.serverId,
        extraScopes: args.extraScopes ?? [],
      })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  readLocalPreviewFile(
    path: string,
    ctx?: LocalPreviewFileContext,
  ): Promise<LocalPreviewFileResult> {
    return this.desktop.readLocalPreviewFile(path, ctx)
  }

  startVoiceCapture(): Promise<VoiceCaptureStarted> {
    return this.desktop.startVoiceCapture()
  }

  stopAndTranscribeVoice(args: VoiceStopAndTranscribeArgs): Promise<VoiceTranscriptionResult> {
    return this.desktop.stopAndTranscribeVoice(args)
  }

  cancelVoiceCapture(): Promise<void> {
    return this.desktop.cancelVoiceCapture()
  }

  subscribeVoiceLevel(handler: VoiceLevelHandler): Promise<() => void> {
    return this.desktop.subscribeVoiceLevel(handler)
  }

  startInterviewVoiceCapture(): Promise<VoiceCaptureStarted> {
    return this.desktop.startInterviewVoiceCapture()
  }

  bargeInInterruptVoice(args: VoiceBargeInInterruptArgs): Promise<VoiceBargeInInterruptAck> {
    return this.desktop.bargeInInterruptVoice(args)
  }

  subscribeVoiceTtsState(handler: VoiceTtsStateHandler): Promise<() => void> {
    return this.desktop.subscribeVoiceTtsState(handler)
  }

  enrollSpeechCredential(args: SpeechEnrollArgs): Promise<SpeechEnrollResult> {
    return this.desktop.enrollSpeechCredential(args)
  }

  exportArtifact(args: ExportArtifactArgs): Promise<ExportArtifactResult> {
    return this.desktop.exportArtifact(args)
  }

  stageArtifactPreview(html: string): Promise<StagedArtifactPreview> {
    return this.desktop.stageArtifactPreview(html)
  }

  revokeArtifactPreview(token: string): Promise<void> {
    return this.desktop.revokeArtifactPreview(token)
  }

  async subscribe(
    topic: StreamTopic,
    handlers: StreamHandlers,
    options?: SubscribeOptions,
  ): Promise<StreamSubscriptionHandle> {
    const requestedId = options?.subscriptionId
    // Pre-check duplicate subscription_id BEFORE touching subscriptions map or invoking IPC.
    if (requestedId !== undefined && this.subscriptions.has(requestedId)) {
      throw new ProtocolErrorException({
        code: 'conflict',
        message: `Duplicate active subscription_id: ${requestedId}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }

    // Iron law: always await hex://server-frame listener BEFORE invoking hex_stream_subscribe.
    await this.ensureServerFrameListener()

    // Re-check after awaiting listener setup in case of concurrent duplicate registration.
    if (requestedId !== undefined && this.subscriptions.has(requestedId)) {
      throw new ProtocolErrorException({
        code: 'conflict',
        message: `Duplicate active subscription_id: ${requestedId}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }

    const bridge = await this.getBridge()
    const subscriptionId = requestedId ?? this.nextSubscriptionId(topic)
    if (this.subscriptions.has(subscriptionId)) {
      throw new ProtocolErrorException({
        code: 'conflict',
        message: `Duplicate active subscription_id: ${subscriptionId}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }

    const validatedSinceSeq =
      options?.sinceSeq !== undefined && options?.sinceSeq !== null
        ? assertSafeU64(options.sinceSeq, 'since_seq')
        : undefined

    const handleState: SubHandleState = {
      currentId: subscriptionId,
      disposed: false,
      record: null,
    }
    const record: SubRecord = {
      id: subscriptionId,
      topic,
      handlers,
      lastSeq: validatedSinceSeq ?? null,
      handleState,
    }
    handleState.record = record
    this.subscriptions.set(subscriptionId, record)

    const args: Record<string, unknown> = {
      topic,
      subscriptionId,
    }
    if (validatedSinceSeq !== undefined) {
      args.sinceSeq = validatedSinceSeq
    }

    try {
      const confirmedId = await bridge.invoke<SubscriptionId>('hex_stream_subscribe', args)
      const finalId = confirmedId || subscriptionId
      if (finalId !== subscriptionId) {
        if (this.subscriptions.has(finalId)) {
          this.subscriptions.delete(subscriptionId)
          throw new ProtocolErrorException({
            code: 'conflict',
            message: `Duplicate active subscription_id: ${finalId}`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        this.subscriptions.delete(subscriptionId)
        record.id = finalId
        handleState.currentId = finalId
        this.subscriptions.set(finalId, record)
      }
      return {
        subscriptionId: finalId,
        topic,
        getCurrentSubscriptionId: () => handleState.currentId,
        getLastSeq: () => handleState.record?.lastSeq ?? null,
        unsubscribe: () => {
          handleState.disposed = true
          return this.unsubscribe(handleState.currentId)
        },
      }
    } catch (err) {
      this.subscriptions.delete(subscriptionId)
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async unsubscribe(subscriptionId: SubscriptionId): Promise<void> {
    const existing = this.subscriptions.get(subscriptionId)
    if (existing) {
      existing.handleState.disposed = true
      this.subscriptions.delete(subscriptionId)
    }
    this.retiredSubscriptionIds.add(subscriptionId)
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('hex_stream_unsubscribe', { subscriptionId })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async dispose(): Promise<void> {
    this.disposed = true
    this.supervisor.stop()
    this.interruptBackoffWait()
    this.recoveryQueue = []
    this.inFlightCommandIds.clear()
    this.connectionStateHandler = null
    this.recoverySummaryHandler = null
    const ids = [...this.subscriptions.keys()]
    for (const id of ids) {
      const rec = this.subscriptions.get(id)
      if (rec) rec.handleState.disposed = true
      this.retiredSubscriptionIds.add(id)
    }
    this.subscriptions.clear()
    const bridge = await this.getBridge().catch(() => null)
    if (bridge) {
      await Promise.allSettled(
        ids.map((subscriptionId) => bridge.invoke<void>('hex_stream_unsubscribe', { subscriptionId })),
      )
    }
    if (this.unlistenFn) {
      this.unlistenFn()
      this.unlistenFn = null
    }
    this.listenerPromise = null
    if (this.workspaceBoundUnlistenFn) {
      this.workspaceBoundUnlistenFn()
      this.workspaceBoundUnlistenFn = null
    }
    this.workspaceBoundListenerPromise = null
    if (this.systemWakeUnlistenFn) {
      this.systemWakeUnlistenFn()
      this.systemWakeUnlistenFn = null
    }
    this.systemWakeListenerPromise = null
    this.desktop.dispose()
  }
}
