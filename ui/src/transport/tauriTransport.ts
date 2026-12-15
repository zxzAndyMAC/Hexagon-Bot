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
  isCommandAckFrame,
  isPongFrame,
  isQueryResultFrame,
  isResyncRequiredFrame,
  isServerErrorFrame,
  isServerFrame,
  isStreamEventFrame,
  type CommandRequest,
  type CommandResponse,
  type QueryRequest,
  type QueryResponse,
  type SafeU64,
  type ServerFrame,
  type StreamTopic,
  type SubscriptionId,
} from '@hexagon/protocol-ts'
import { isWorkspaceScope } from '@/lib/workspaceScope'
import {
  normalizeProtocolError,
  ProtocolErrorException,
  type CliInstallStatus,
  type CliStatusResult,
  type ConfirmBackendUpdateArgs,
  type HexClient,
  type HostCommandAckHandler,
  type HostErrorHandler,
  type PickWorkspaceResult,
  type ResyncNotice,
  type ResyncSnapshotHandler,
  type StreamHandlers,
  type StreamSubscriptionHandle,
  type SubscribeOptions,
  type WorkspaceBoundEventPayload,
  type WorkspaceBoundHandler,
} from './client'

/** Fail-closed prohibited direct command ops on BOTH `hex_command` AND `hex_native_command` (w3-ipc-contract). */
const PROHIBITED_DIRECT_OPS = new Set<CommandRequest['op']>([
  'bind_workspace_path',
  'execute_approved_scm_hook',
  'resolve_recovery_checkpoint',
  'confirm_backend_update',
])

const VALID_CLI_STATUSES = new Set<CliInstallStatus>(['installed', 'available', 'blocked', 'unavailable'])

function normalizeResolveNeedsYou(
  req: Extract<CommandRequest, { op: 'resolve_needs_you' }>,
): Extract<CommandRequest, { op: 'resolve_needs_you' }> {
  // 233 e2644: empty or whitespace-only note -> null; non-empty note MUST be preserved verbatim without trimming.
  const rawNote = req.note ?? null
  const normalizedNote = rawNote !== null && rawNote.trim().length > 0 ? rawNote : null
  const normalizedDecision =
    req.decision.kind === 'confirm_recovery'
      ? { ...req.decision, new_command_id: null }
      : req.decision
  return {
    op: 'resolve_needs_you',
    item_id: req.item_id,
    decision: normalizedDecision,
    note: normalizedNote,
    host_approval_receipt_id: null,
  }
}

function normalizeCompleteConnectorAuth(
  req: Extract<CommandRequest, { op: 'complete_connector_auth' }>,
): Extract<CommandRequest, { op: 'complete_connector_auth' }> {
  return {
    op: 'complete_connector_auth',
    command_id: req.command_id,
    connector_id: req.connector_id,
    challenge_id: req.challenge_id,
    credential_receipt_id: null,
  }
}

export type TauriInvokeFn = <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>
export type TauriUnlistenFn = () => void
export type TauriListenFn = <T>(
  event: string,
  handler: (event: { payload: T }) => void,
) => Promise<TauriUnlistenFn>

export interface TauriBridge {
  invoke: TauriInvokeFn
  listen: TauriListenFn
}

export interface TauriTransportOptions {
  /** Delay between `protocol_info` recovery probes after `backend_unavailable` (ms, default 150). */
  recoveryPollDelayMs?: number
  /** Maximum `protocol_info` recovery probe attempts before surfacing host error (default 20). */
  maxRecoveryAttempts?: number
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

export class TauriTransport implements HexClient {
  readonly mode = 'tauri' as const
  private bridgePromise: Promise<TauriBridge> | null = null
  private injectedBridge?: TauriBridge
  private listenerPromise: Promise<TauriUnlistenFn> | null = null
  private unlistenFn: TauriUnlistenFn | null = null
  private workspaceBoundListenerPromise: Promise<TauriUnlistenFn> | null = null
  private workspaceBoundUnlistenFn: TauriUnlistenFn | null = null
  private reqCounter = 0
  private subCounter = 0
  private subscriptions = new Map<SubscriptionId, SubRecord>()
  private retiredSubscriptionIds = new Set<SubscriptionId>()
  private uiCommandRequestIds = new Set<string>()
  private daemonInstanceEpoch: SafeU64 | null = null
  private resyncHandler: ResyncSnapshotHandler | null = null
  private hostErrorHandler: HostErrorHandler | null = null
  private hostCommandAckHandler: HostCommandAckHandler | null = null
  private workspaceBoundHandler: WorkspaceBoundHandler | null = null
  private disposed = false
  private inRecovery = false
  private resyncChain: Promise<void> = Promise.resolve()
  private recoveryQueue: SubRecord[] = []
  private recoveryScheduled = false
  private recoveryReason = ''
  private readonly recoveryPollDelayMs: number
  private readonly maxRecoveryAttempts: number

  constructor(bridge?: TauriBridge, options: TauriTransportOptions = {}) {
    this.injectedBridge = bridge
    this.recoveryPollDelayMs = options.recoveryPollDelayMs ?? 150
    this.maxRecoveryAttempts = options.maxRecoveryAttempts ?? 20
  }

  setResyncHandler(handler: ResyncSnapshotHandler | null): void {
    this.resyncHandler = handler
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

  /** Ensures hex://server-frame and hex://workspace-bound listeners are attached early (e.g. during bootstrap) so host-pushed alerts, hotkey ACKs, and native folder drops are never missed. */
  async ensureListenerReady(): Promise<void> {
    await Promise.all([
      this.ensureServerFrameListener(),
      this.ensureWorkspaceBoundListener(),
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
    if (this.injectedBridge) return Promise.resolve(this.injectedBridge)
    if (!this.bridgePromise) {
      this.bridgePromise = loadDefaultBridge()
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
      } else if (epoch !== this.daemonInstanceEpoch) {
        const previousEpoch = this.daemonInstanceEpoch
        this.daemonInstanceEpoch = epoch
        this.triggerResync({
          trigger: 'daemon_instance_epoch_changed',
          subscriptionId: frame.subscription_id,
          reason: `daemon_instance_epoch changed (${previousEpoch} -> ${epoch})`,
          currentHeadSeq: null,
          previousEpoch,
          daemonInstanceEpoch: epoch,
        })
        return
      }

      // Idempotent deduplication: ignore replayed or out-of-order seq <= lastSeq.
      if (record.lastSeq !== null && seq <= record.lastSeq) return
      record.lastSeq = seq
      record.handlers.onEvent(frame.payload, seq)
      return
    }

    if (isResyncRequiredFrame(frame)) {
      // O(1) drop for late ResyncRequired targeting an already invalidated subscription_id.
      if (!this.subscriptions.has(frame.subscription_id)) return
      const headSeq = assertSafeU64(frame.current_head_seq, 'current_head_seq')
      this.triggerResync({
        trigger: 'resync_required',
        subscriptionId: frame.subscription_id,
        reason: frame.reason,
        currentHeadSeq: headSeq,
        previousEpoch: this.daemonInstanceEpoch,
        daemonInstanceEpoch: this.daemonInstanceEpoch,
      })
      return
    }

    if (isPongFrame(frame)) {
      const epoch = assertSafeU64(frame.daemon_instance_epoch, 'daemon_instance_epoch')
      if (this.daemonInstanceEpoch === null) {
        this.daemonInstanceEpoch = epoch
      } else if (epoch !== this.daemonInstanceEpoch) {
        const previousEpoch = this.daemonInstanceEpoch
        this.daemonInstanceEpoch = epoch
        if (this.subscriptions.size > 0) {
          this.triggerResync({
            trigger: 'daemon_instance_epoch_changed',
            subscriptionId: null,
            reason: `daemon_instance_epoch changed via pong (${previousEpoch} -> ${epoch})`,
            currentHeadSeq: null,
            previousEpoch,
            daemonInstanceEpoch: epoch,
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

        // Local disconnect / daemon invalidation: immediately detach old subscription & enter recovery.
        if (frame.error.code === 'backend_unavailable') {
          this.subscriptions.delete(frame.subscription_id)
          this.retiredSubscriptionIds.add(frame.subscription_id)
          record.lastSeq = null
          this.recoveryQueue.push(record)
          this.recoveryReason = frame.error.message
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
   * Step 1 (synchronous): immediately invalidate & clear all active old subscription_ids and lastSeq cursors
   * so late-arriving frames in the JS event queue are 100% dropped.
   * Step 2 (async): fetch authoritative snapshots via `resyncHandler`.
   * Step 3 (async): allocate brand-new unique subscription_ids and resubscribe via `hex_stream_subscribe`.
   */
  private triggerResync(notice: ResyncNotice): void {
    const previousSubs = [...this.subscriptions.values()]
    for (const sub of previousSubs) {
      this.retiredSubscriptionIds.add(sub.id)
      sub.lastSeq = null
    }
    this.subscriptions.clear()

    this.resyncChain = this.resyncChain.then(async () => {
      if (this.disposed) return
      const bridge = await this.getBridge().catch(() => null)
      if (bridge && previousSubs.length > 0) {
        await Promise.allSettled(
          previousSubs.map((sub) => bridge.invoke<void>('hex_stream_unsubscribe', { subscriptionId: sub.id })),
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
      await this.resubscribeBatch(previousSubs, notice)
    })
  }

  /** Coalesces per-subscription `backend_unavailable` disconnects and recovers after `protocol_info` succeeds. */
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

      for (let attempt = 0; attempt < this.maxRecoveryAttempts; attempt += 1) {
        if (this.disposed) return
        try {
          const res = await this.query({ op: 'protocol_info' })
          if (res.op === 'protocol_info') {
            recoveredEpoch = assertSafeU64(res.info.daemon_instance_epoch, 'daemon_instance_epoch')
            break
          }
        } catch (err) {
          lastProbeErr = err
          if (attempt + 1 < this.maxRecoveryAttempts && this.recoveryPollDelayMs > 0) {
            await new Promise((r) => setTimeout(r, this.recoveryPollDelayMs))
          }
        }
      }

      if (this.disposed) return
      if (recoveredEpoch === null) {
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

      const previousEpoch = this.daemonInstanceEpoch
      this.daemonInstanceEpoch = recoveredEpoch

      // If daemon epoch changed, also invalidate any remaining active subscriptions from the old epoch.
      if (previousEpoch !== null && recoveredEpoch !== previousEpoch && this.subscriptions.size > 0) {
        for (const stale of this.subscriptions.values()) {
          this.retiredSubscriptionIds.add(stale.id)
          stale.lastSeq = null
          detached.push(stale)
        }
        this.subscriptions.clear()
      }

      const notice: ResyncNotice = {
        trigger: 'backend_unavailable',
        subscriptionId: detached[0]?.id ?? null,
        reason: this.recoveryReason || 'backend_unavailable',
        currentHeadSeq: null,
        previousEpoch,
        daemonInstanceEpoch: recoveredEpoch,
      }

      try {
        await this.resyncHandler?.(notice)
      } catch (err) {
        this.hostErrorHandler?.(normalizeProtocolError(err), null)
      }

      if (this.disposed) return
      await this.resubscribeBatch(detached, notice)
    } finally {
      this.inRecovery = false
    }
  }

  private async resubscribeBatch(previousSubs: SubRecord[], notice: ResyncNotice): Promise<void> {
    if (previousSubs.length === 0 || this.disposed) return
    await this.ensureServerFrameListener()
    const bridge = await this.getBridge()

    for (const prev of previousSubs) {
      if (this.disposed || prev.handleState.disposed) continue

      const nextId = this.nextSubscriptionId(prev.topic)
      // Same-instance ResyncRequired resumes ONLY the triggering subscription from `current_head_seq`.
      // Epoch change or backend_unavailable recovery MUST always pass `sinceSeq: null` (omitted).
      const sinceSeq =
        notice.trigger === 'resync_required' &&
        notice.subscriptionId === prev.id &&
        notice.currentHeadSeq !== null
          ? assertSafeU64(notice.currentHeadSeq, 'current_head_seq')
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
        } else if (epoch !== this.daemonInstanceEpoch) {
          const previousEpoch = this.daemonInstanceEpoch
          this.daemonInstanceEpoch = epoch
          if (this.subscriptions.size > 0) {
            this.triggerResync({
              trigger: 'daemon_instance_epoch_changed',
              subscriptionId: null,
              reason: `daemon_instance_epoch changed via protocol_info (${previousEpoch} -> ${epoch})`,
              currentHeadSeq: null,
              previousEpoch,
              daemonInstanceEpoch: epoch,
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
    // Fail-closed security boundary: deprecated/host-only commands MUST NEVER be dispatched over hex_command.
    if (PROHIBITED_DIRECT_OPS.has(req.op)) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: `Prohibited command "${req.op}" cannot be dispatched over hex_command`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    // Privileged native-attested commands & forged receipts MUST fail-closed on hex_command.
    if (
      req.op === 'begin_credential_enrollment' ||
      (req.op === 'complete_connector_auth' && req.credential_receipt_id != null) ||
      (req.op === 'resolve_needs_you' && req.host_approval_receipt_id != null)
    ) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: `Command "${req.op}" requires hex_native_command or null host receipt`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }

    const sanitizedReq: CommandRequest =
      req.op === 'resolve_needs_you'
        ? normalizeResolveNeedsYou(req)
        : req.op === 'complete_connector_auth'
          ? normalizeCompleteConnectorAuth(req)
          : req

    const bridge = await this.getBridge()
    const requestId = this.nextRequestId('c')
    // Record UI-initiated request_id BEFORE invoke so any matching broadcast CommandAck is not double-consumed.
    this.trackUiRequestId(requestId)
    const frame = createCommandFrame(requestId, sanitizedReq)
    try {
      const res = await bridge.invoke<ServerFrame>('hex_command', { frame })
      return this.unwrapCommandAck(res, 'hex_command')
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async nativeCommand(req: CommandRequest): Promise<CommandResponse> {
    if (PROHIBITED_DIRECT_OPS.has(req.op)) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: `Prohibited command "${req.op}" cannot be dispatched over hex_native_command`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    // Only the three host-attested commands are allowed on hex_native_command (approval.rs::intent).
    if (
      req.op !== 'begin_credential_enrollment' &&
      req.op !== 'complete_connector_auth' &&
      req.op !== 'resolve_needs_you'
    ) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: `Command "${req.op}" is not permitted on hex_native_command`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (
      (req.op === 'complete_connector_auth' && req.credential_receipt_id != null) ||
      (req.op === 'resolve_needs_you' && req.host_approval_receipt_id != null)
    ) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: `Renderer MUST NOT supply forged receipt IDs on hex_native_command`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }

    const sanitizedReq: CommandRequest =
      req.op === 'resolve_needs_you'
        ? normalizeResolveNeedsYou(req)
        : req.op === 'complete_connector_auth'
          ? normalizeCompleteConnectorAuth(req)
          : req

    const bridge = await this.getBridge()
    const requestId = this.nextRequestId('c')
    this.trackUiRequestId(requestId)
    const frame = createCommandFrame(requestId, sanitizedReq)
    try {
      const res = await bridge.invoke<ServerFrame>('hex_native_command', { frame })
      return this.unwrapCommandAck(res, 'hex_native_command')
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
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

  async cliStatus(): Promise<CliStatusResult> {
    const bridge = await this.getBridge()
    try {
      // Zero-arg strict empty object contract with crates/hex-desktop/src/main.rs.
      const res = await bridge.invoke<{ status?: unknown }>('hex_cli_status', {})
      if (res && typeof res === 'object' && typeof res.status === 'string' && VALID_CLI_STATUSES.has(res.status as CliInstallStatus)) {
        return { status: res.status as CliInstallStatus }
      }
      return { status: 'unavailable' }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async installCli(): Promise<CliStatusResult> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<{ status?: unknown }>('hex_install_cli', {})
      if (res && typeof res === 'object' && typeof res.status === 'string' && VALID_CLI_STATUSES.has(res.status as CliInstallStatus)) {
        return { status: res.status as CliInstallStatus }
      }
      return { status: 'unavailable' }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async enableNotifications(): Promise<boolean> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_enable_notifications', {})
      return Boolean(res)
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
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
    this.recoveryQueue = []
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
  }
}
