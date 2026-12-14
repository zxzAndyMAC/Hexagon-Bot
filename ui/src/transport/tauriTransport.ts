// Tauri 2 IPC transport locked with W1B-DESKTOP (msg_0ddba6755512):
// - hex_query:   invoke<ServerFrame>('hex_query', { frame })
// - hex_command: invoke<ServerFrame>('hex_command', { frame })
// - hex://server-frame: MUST attach listen() BEFORE calling hex_stream_subscribe
// - hex_stream_subscribe: invoke<SubscriptionId>('hex_stream_subscribe', { topic, subscriptionId, sinceSeq? })
// - hex_stream_unsubscribe: invoke<void>('hex_stream_unsubscribe', { subscriptionId })
// - NEVER listens to undefined events (no hex://connection-state / hex://cua-emergency-stop)
import {
  assertSafeU64,
  createCommandFrame,
  createQueryFrame,
  isCommandAckFrame,
  isQueryResultFrame,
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
import {
  normalizeProtocolError,
  ProtocolErrorException,
  type HexClient,
  type StreamHandlers,
  type StreamSubscriptionHandle,
  type SubscribeOptions,
} from './client'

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

interface SubRecord {
  id: SubscriptionId
  topic: StreamTopic
  handlers: StreamHandlers
  lastSeq: SafeU64 | null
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
  private reqCounter = 0
  private subCounter = 0
  private subscriptions = new Map<SubscriptionId, SubRecord>()

  constructor(bridge?: TauriBridge) {
    this.injectedBridge = bridge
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

  private nextSubscriptionId(topic: StreamTopic): SubscriptionId {
    this.subCounter += 1
    return `sub_${topic.kind}_${this.subCounter}`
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

  private handleServerFrame(frame: unknown): void {
    if (!isServerFrame(frame)) return
    if (isStreamEventFrame(frame)) {
      const record = this.subscriptions.get(frame.subscription_id)
      if (!record) return
      // Idempotent deduplication: ignore replayed or out-of-order seq <= lastSeq.
      if (record.lastSeq !== null && frame.seq <= record.lastSeq) return
      record.lastSeq = frame.seq
      record.handlers.onEvent(frame.payload, frame.seq)
      return
    }
    if (isServerErrorFrame(frame) && frame.subscription_id) {
      const record = this.subscriptions.get(frame.subscription_id)
      record?.handlers.onError?.(frame.error)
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
      return res.result
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async command(req: CommandRequest): Promise<CommandResponse> {
    const bridge = await this.getBridge()
    const frame = createCommandFrame(this.nextRequestId('c'), req)
    try {
      const res = await bridge.invoke<ServerFrame>('hex_command', { frame })
      if (!isServerFrame(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Received malformed ServerFrame from hex_command',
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
      return res.result
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async subscribe(
    topic: StreamTopic,
    handlers: StreamHandlers,
    options?: SubscribeOptions,
  ): Promise<StreamSubscriptionHandle> {
    // Iron law: always await hex://server-frame listener BEFORE invoking hex_stream_subscribe.
    await this.ensureServerFrameListener()
    const bridge = await this.getBridge()
    const subscriptionId = options?.subscriptionId ?? this.nextSubscriptionId(topic)
    const validatedSinceSeq =
      options?.sinceSeq !== undefined && options?.sinceSeq !== null
        ? assertSafeU64(options.sinceSeq, 'since_seq')
        : undefined

    const record: SubRecord = {
      id: subscriptionId,
      topic,
      handlers,
      lastSeq: validatedSinceSeq ?? null,
    }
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
        this.subscriptions.delete(subscriptionId)
        record.id = finalId
        this.subscriptions.set(finalId, record)
      }
      return {
        subscriptionId: finalId,
        topic,
        getLastSeq: () => record.lastSeq,
        unsubscribe: () => this.unsubscribe(finalId),
      }
    } catch (err) {
      this.subscriptions.delete(subscriptionId)
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async unsubscribe(subscriptionId: SubscriptionId): Promise<void> {
    this.subscriptions.delete(subscriptionId)
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('hex_stream_unsubscribe', { subscriptionId })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async dispose(): Promise<void> {
    const ids = [...this.subscriptions.keys()]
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
  }
}
