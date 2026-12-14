import { afterEach, describe, expect, it } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type {
  CuaEmergencyStopAck,
  DebugLogStatus,
  QueryRequest,
  ServerFrame,
  SessionSummary,
  StreamPayload,
  WorkspaceScope,
} from '@hexagon/protocol-ts'
import { TauriTransport, type TauriBridge } from './tauriTransport'
import { DemoTransport } from './demoTransport'
import { ProtocolErrorException } from './client'
import { makeDemoWorkspaceFromPath, WORKSPACE_SCOPE_ID_RE } from '@/lib/workspaceScope'
import { App } from '@/App'
import { ToastHost } from '@/components/ToastHost'
import { useAppStore } from '@/store'
import { TooltipProvider } from '@/components/ui/tooltip'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

function makeAck(overrides: Partial<CuaEmergencyStopAck> = {}): CuaEmergencyStopAck {
  return {
    session_id: 'sess-1',
    cua_run_id: 'cua-1',
    outcome: 'stopped',
    scope: 'local_cua_and_browser_write_leases',
    affected_run_count: 1,
    frozen_within_ms: 19,
    state: 'paused_for_decision',
    cleanup: 'confirmed',
    reason: null,
    ...overrides,
  }
}

describe('TauriTransport locked IPC contract & W1W resync/security guardrails', () => {
  afterEach(async () => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
    await useAppStore.getState().disposeTransport()
    useAppStore.setState({
      toasts: [],
      hostAlert: null,
      cuaSnapshot: null,
      cuaError: null,
      cuaAnnouncement: '',
      lastCuaStopAck: null,
      lastCuaStopSource: null,
      sessions: [],
      snapshots: {},
      activeSessionId: null,
      debugLogStatus: null,
      sidecarOpen: false,
      settingsOpen: false,
      activeView: 'chat',
    })
  })

  it('wraps hex_query and hex_command in { frame: ClientFrame } and unpacks ServerFrame', async () => {
    const calls: { cmd: string; args?: Record<string, unknown> }[] = []
    const bridge: TauriBridge = {
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        calls.push({ cmd, args })
        const frame = args?.frame as { type: string; request_id: string }
        if (cmd === 'hex_query') {
          const res: ServerFrame = {
            type: 'query_result',
            request_id: frame.request_id,
            result: {
              op: 'protocol_info',
              info: {
                protocol_version: 1,
                min_supported_version: 1,
                max_safe_js_integer: 9_007_199_254_740_991,
                daemon_instance_epoch: 1,
              },
              host: { kind: 'local_host' },
            },
          }
          return res as T
        }
        if (cmd === 'hex_command') {
          const res: ServerFrame = {
            type: 'command_ack',
            request_id: frame.request_id,
            result: {
              op: 'cua_emergency_stopped',
              ack: makeAck(),
            },
          }
          return res as T
        }
        throw new Error(`unexpected cmd ${cmd}`)
      },
      listen: async () => () => {},
    }

    const transport = new TauriTransport(bridge)
    const qRes = await transport.query({ op: 'protocol_info' })
    expect(qRes.op).toBe('protocol_info')
    expect(transport.getDaemonInstanceEpoch()).toBe(1)
    expect(calls[0].cmd).toBe('hex_query')
    expect(calls[0].args).toHaveProperty('frame')
    expect(calls[0].args).not.toHaveProperty('query')
    expect((calls[0].args!.frame as { type: string }).type).toBe('query')

    const cRes = await transport.command({ op: 'emergency_stop_cua', session_id: 'sess-1' })
    expect(cRes.op).toBe('cua_emergency_stopped')
    expect(calls[1].cmd).toBe('hex_command')
    expect(calls[1].args).toHaveProperty('frame')
    expect(calls[1].args).not.toHaveProperty('command')
    expect((calls[1].args!.frame as { type: string }).type).toBe('command')
  })

  it('rejects with ProtocolErrorException on error ServerFrame', async () => {
    const bridge: TauriBridge = {
      invoke: async <T,>() => {
        const res: ServerFrame = {
          type: 'error',
          request_id: 'c_1',
          subscription_id: null,
          error: {
            code: 'cua_unsupported',
            message: 'CUA backend not wired in W1',
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        }
        return res as T
      },
      listen: async () => () => {},
    }
    const transport = new TauriTransport(bridge)
    await expect(transport.command({ op: 'emergency_stop_cua', session_id: null })).rejects.toBeInstanceOf(
      ProtocolErrorException,
    )
  })

  it('enforces listen-before-subscribe iron law, multi-topic subscriptionIds, sinceSeq=0, dedupe, and no undefined events', async () => {
    const timeline: string[] = []
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    const subscribedArgs: Record<string, unknown>[] = []
    const unsubscribedArgs: Record<string, unknown>[] = []
    const listenedEvents: string[] = []

    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        listenedEvents.push(event)
        timeline.push(`listen:${event}`)
        if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {
          timeline.push(`unlisten:${event}`)
        }
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        timeline.push(`invoke:${cmd}`)
        if (cmd === 'hex_stream_subscribe') {
          subscribedArgs.push(args ?? {})
          return (args?.subscriptionId as string) as T
        }
        if (cmd === 'hex_stream_unsubscribe') {
          unsubscribedArgs.push(args ?? {})
          return undefined as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    const usageEvents: { seq: number; payload: StreamPayload }[] = []
    const sessionEvents: { seq: number; payload: StreamPayload }[] = []

    const subA = await transport.subscribe(
      { kind: 'usage_micro_card' },
      { onEvent: (payload, seq) => usageEvents.push({ seq, payload }) },
      { subscriptionId: 'sub_usage_1' },
    )
    const subB = await transport.subscribe(
      { kind: 'session_timeline', session_id: 'sess-42' },
      { onEvent: (payload, seq) => sessionEvents.push({ seq, payload }) },
      { subscriptionId: 'sub_sess_42', sinceSeq: 0 },
    )

    expect(timeline[0]).toBe('listen:hex://server-frame')
    expect(timeline[1]).toBe('invoke:hex_stream_subscribe')
    expect(listenedEvents).toEqual(['hex://server-frame'])

    expect(subscribedArgs[0]).toEqual({ topic: { kind: 'usage_micro_card' }, subscriptionId: 'sub_usage_1' })
    expect(subscribedArgs[1]).toEqual({
      topic: { kind: 'session_timeline', session_id: 'sess-42' },
      subscriptionId: 'sub_sess_42',
      sinceSeq: 0,
    })

    expect(frameHandler).not.toBeNull()
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: 'sub_sess_42',
        daemon_instance_epoch: 1,
        seq: 0, // <= sinceSeq(0) must be dropped
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-42',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 0,
            delta: 'stale',
          },
        },
      },
    })
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: 'sub_sess_42',
        daemon_instance_epoch: 1,
        seq: 1,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-42',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 1,
            delta: 'fresh',
          },
        },
      },
    })
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: 'sub_sess_42',
        daemon_instance_epoch: 1,
        seq: 1, // duplicate seq must be dropped
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-42',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 1,
            delta: 'dup',
          },
        },
      },
    })
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: 'sub_usage_1',
        daemon_instance_epoch: 1,
        seq: 1, // independent subscription cursor
        payload: {
          channel: 'usage_micro_card',
          tick: {
            live_tok_per_sec: 80.5,
            measurement_source: 'exact',
            timestamp_ms: 1000,
          },
        },
      },
    })

    expect(sessionEvents).toHaveLength(1)
    expect(sessionEvents[0].seq).toBe(1)
    expect(usageEvents).toHaveLength(1)
    expect(subA.getLastSeq()).toBe(1)
    expect(subB.getLastSeq()).toBe(1)

    await subB.unsubscribe()
    expect(unsubscribedArgs).toEqual([{ subscriptionId: 'sub_sess_42' }])
    await transport.dispose()
  })

  it('pre-checks duplicate active subscription_id before mutating map or invoking IPC, preserving original handler and cursor', async () => {
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    let subscribeCalls = 0
    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_stream_subscribe') {
          subscribeCalls += 1
          return (args?.subscriptionId as string) as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    const origEvents: number[] = []
    const dupEvents: number[] = []

    const orig = await transport.subscribe(
      { kind: 'usage_micro_card' },
      { onEvent: (_p, seq) => origEvents.push(seq) },
      { subscriptionId: 'sub_dup_guard', sinceSeq: 5 },
    )
    expect(subscribeCalls).toBe(1)

    // Attempt to register same active subscriptionId -> MUST reject BEFORE invoking hex_stream_subscribe
    await expect(
      transport.subscribe(
        { kind: 'backend_status' },
        { onEvent: (_p, seq) => dupEvents.push(seq) },
        { subscriptionId: 'sub_dup_guard', sinceSeq: 0 },
      ),
    ).rejects.toMatchObject({ name: 'ProtocolErrorException', code: 'conflict' })

    expect(subscribeCalls).toBe(1)
    expect(orig.getLastSeq()).toBe(5)

    // Seq 5 still dropped by preserved cursor, seq 6 routed strictly to original handler
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: 'sub_dup_guard',
        daemon_instance_epoch: 1,
        seq: 5,
        payload: {
          channel: 'usage_micro_card',
          tick: { live_tok_per_sec: 10, measurement_source: 'exact', timestamp_ms: 100 },
        },
      },
    })
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: 'sub_dup_guard',
        daemon_instance_epoch: 1,
        seq: 6,
        payload: {
          channel: 'usage_micro_card',
          tick: { live_tok_per_sec: 20, measurement_source: 'exact', timestamp_ms: 200 },
        },
      },
    })

    expect(origEvents).toEqual([6])
    expect(dupEvents).toEqual([])
    expect(orig.getLastSeq()).toBe(6)
    await transport.dispose()
  })

  it('handles same-instance ResyncRequired by invalidating old id/cursor, reloading snapshots, resubscribing with fresh unique id + current_head_seq, and dropping late old-id frames', async () => {
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    const timeline: string[] = []
    const subscribedCalls: Record<string, unknown>[] = []

    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        timeline.push(cmd)
        if (cmd === 'hex_stream_subscribe') {
          subscribedCalls.push(args ?? {})
          return (args?.subscriptionId as string) as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    const receivedSeqs: number[] = []
    const receivedErrors: string[] = []
    let snapshotReloadCount = 0

    transport.setResyncHandler(async (notice) => {
      expect(notice.trigger).toBe('resync_required')
      expect(notice.currentHeadSeq).toBe(42)
      timeline.push('snapshot_reload')
      snapshotReloadCount += 1

      // Late frames arriving WHILE snapshot reload is in flight with old subscription_id MUST be dropped!
      frameHandler!({
        payload: {
          type: 'stream_event',
          subscription_id: 'sub_old_session',
          daemon_instance_epoch: 1,
          seq: 99,
          payload: {
            channel: 'session_delta',
            delta: {
              kind: 'text_delta',
              session_id: 'sess-1',
              turn_id: 't1',
              bot_id: 'b1',
              attempt_epoch: 1,
              seq: 99,
              delta: 'late-in-flight',
            },
          },
        },
      })
      frameHandler!({
        payload: {
          type: 'resync_required',
          subscription_id: 'sub_old_session',
          reason: 'duplicate-late',
          current_head_seq: 100,
        },
      })
      frameHandler!({
        payload: {
          type: 'error',
          request_id: null,
          subscription_id: 'sub_old_session',
          error: {
            code: 'internal',
            message: 'stale error on old id',
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        },
      })
    })

    const sub = await transport.subscribe(
      { kind: 'session_timeline', session_id: 'sess-1' },
      {
        onEvent: (_p, seq) => receivedSeqs.push(seq),
        onError: (err) => receivedErrors.push(err.message),
      },
      { subscriptionId: 'sub_old_session', sinceSeq: 10 },
    )

    frameHandler!({
      payload: {
        type: 'resync_required',
        subscription_id: 'sub_old_session',
        reason: 'ring_buffer_lagged',
        current_head_seq: 42,
      },
    })
    await transport.waitForIdle()

    expect(snapshotReloadCount).toBe(1)
    expect(subscribedCalls).toHaveLength(2)
    const rotatedId = sub.getCurrentSubscriptionId()
    expect(rotatedId).not.toBe('sub_old_session')
    expect(subscribedCalls[1]).toEqual({
      topic: { kind: 'session_timeline', session_id: 'sess-1' },
      subscriptionId: rotatedId,
      sinceSeq: 42,
    })
    expect(timeline.indexOf('snapshot_reload')).toBeLessThan(timeline.lastIndexOf('hex_stream_subscribe'))

    // Late frames carrying old subscription_id AFTER rotation MUST be 100% dropped!
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: 'sub_old_session',
        daemon_instance_epoch: 1,
        seq: 50,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-1',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 50,
            delta: 'late-after-rotate',
          },
        },
      },
    })
    // Event on rotated subscription_id at seq <= 42 dropped; seq 43 delivered!
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: rotatedId,
        daemon_instance_epoch: 1,
        seq: 42,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-1',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 42,
            delta: 'at-head',
          },
        },
      },
    })
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: rotatedId,
        daemon_instance_epoch: 1,
        seq: 43,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-1',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 43,
            delta: 'fresh-after-resync',
          },
        },
      },
    })

    expect(receivedSeqs).toEqual([43])
    expect(receivedErrors).toEqual([])
    expect(sub.getLastSeq()).toBe(43)
    await transport.dispose()
  })

  it('handles daemon_instance_epoch change by reloading snapshots and resubscribing with fresh unique id and sinceSeq=null', async () => {
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    const subscribedCalls: Record<string, unknown>[] = []
    let resyncCount = 0

    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_query') {
          const frame = args?.frame as { request_id: string }
          const res: ServerFrame = {
            type: 'query_result',
            request_id: frame.request_id,
            result: {
              op: 'protocol_info',
              info: {
                protocol_version: 1,
                min_supported_version: 1,
                max_safe_js_integer: 9_007_199_254_740_991,
                daemon_instance_epoch: 1,
              },
              host: { kind: 'local_host' },
            },
          }
          return res as T
        }
        if (cmd === 'hex_stream_subscribe') {
          subscribedCalls.push(args ?? {})
          return (args?.subscriptionId as string) as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    const receivedSeqs: number[] = []
    transport.setResyncHandler((notice) => {
      expect(notice.trigger).toBe('daemon_instance_epoch_changed')
      expect(notice.previousEpoch).toBe(1)
      expect(notice.daemonInstanceEpoch).toBe(2)
      expect(notice.currentHeadSeq).toBeNull()
      resyncCount += 1
    })

    await transport.query({ op: 'protocol_info' })
    const sub = await transport.subscribe(
      { kind: 'session_timeline', session_id: 'sess-epoch' },
      { onEvent: (_p, seq) => receivedSeqs.push(seq) },
    )
    const firstId = sub.getCurrentSubscriptionId()

    // Receive seq 50 in epoch 1
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: firstId,
        daemon_instance_epoch: 1,
        seq: 50,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-epoch',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 50,
            delta: 'epoch1',
          },
        },
      },
    })
    expect(receivedSeqs).toEqual([50])

    // Epoch jumps to 2 -> MUST invalidate old cursor (50), reload snapshot, resubscribe with brand-new id + NO sinceSeq
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: firstId,
        daemon_instance_epoch: 2,
        seq: 1,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-epoch',
            turn_id: 't2',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 1,
            delta: 'trigger-epoch-change',
          },
        },
      },
    })
    await transport.waitForIdle()

    expect(resyncCount).toBe(1)
    expect(transport.getDaemonInstanceEpoch()).toBe(2)
    const secondId = sub.getCurrentSubscriptionId()
    expect(secondId).not.toBe(firstId)
    expect(subscribedCalls[1]).toEqual({
      topic: { kind: 'session_timeline', session_id: 'sess-epoch' },
      subscriptionId: secondId,
    })
    expect(subscribedCalls[1]).not.toHaveProperty('sinceSeq')

    // Old id late event dropped; new id seq 1 accepted (proving old cursor 50 was wiped!)
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: firstId,
        daemon_instance_epoch: 2,
        seq: 99,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-epoch',
            turn_id: 't2',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 99,
            delta: 'stale-old-id',
          },
        },
      },
    })
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: secondId,
        daemon_instance_epoch: 2,
        seq: 1,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-epoch',
            turn_id: 't2',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 1,
            delta: 'new-epoch-seq-1',
          },
        },
      },
    })

    expect(receivedSeqs).toEqual([50, 1])
    await transport.dispose()
  })

  it('recovers from per-subscription Error(backend_unavailable): clears old binding, drops late old-id frames, probes protocol_info, reloads snapshots, and resubscribes with fresh unique id + sinceSeq=null', async () => {
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    const subscribedCalls: Record<string, unknown>[] = []
    let probeAttempts = 0
    let snapshotReloads = 0

    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_query') {
          const frame = args?.frame as { request_id: string; query: { op: string } }
          if (frame.query.op === 'protocol_info') {
            probeAttempts += 1
            if (probeAttempts === 1) {
              // First probe fails while daemon is restarting
              const errFrame: ServerFrame = {
                type: 'error',
                request_id: frame.request_id,
                subscription_id: null,
                error: {
                  code: 'backend_unavailable',
                  message: 'daemon still restarting',
                  retryable: true,
                  recovery_action: { kind: 'retry' },
                },
              }
              return errFrame as T
            }
            const okFrame: ServerFrame = {
              type: 'query_result',
              request_id: frame.request_id,
              result: {
                op: 'protocol_info',
                info: {
                  protocol_version: 1,
                  min_supported_version: 1,
                  max_safe_js_integer: 9_007_199_254_740_991,
                  daemon_instance_epoch: 3,
                },
                host: { kind: 'local_host' },
              },
            }
            return okFrame as T
          }
        }
        if (cmd === 'hex_stream_subscribe') {
          subscribedCalls.push(args ?? {})
          return (args?.subscriptionId as string) as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge, { recoveryPollDelayMs: 0 })
    const events: number[] = []
    const errors: string[] = []
    transport.setResyncHandler((notice) => {
      expect(notice.trigger).toBe('backend_unavailable')
      expect(notice.daemonInstanceEpoch).toBe(3)
      expect(notice.currentHeadSeq).toBeNull()
      snapshotReloads += 1
    })

    const sub = await transport.subscribe(
      { kind: 'session_timeline', session_id: 'sess-rec' },
      {
        onEvent: (_p, seq) => events.push(seq),
        onError: (err) => errors.push(err.code),
      },
      { sinceSeq: 25 },
    )
    const oldId = sub.getCurrentSubscriptionId()

    // Emit per-subscription backend_unavailable error
    frameHandler!({
      payload: {
        type: 'error',
        request_id: null,
        subscription_id: oldId,
        error: {
          code: 'backend_unavailable',
          message: 'local socket disconnected',
          retryable: true,
          recovery_action: { kind: 'retry' },
        },
      },
    })

    // Immediately after disconnect (same tick), late frames on oldId MUST be dropped O(1)!
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: oldId,
        daemon_instance_epoch: 1,
        seq: 26,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-rec',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 26,
            delta: 'stale-late',
          },
        },
      },
    })
    frameHandler!({
      payload: {
        type: 'error',
        request_id: null,
        subscription_id: oldId,
        error: {
          code: 'internal',
          message: 'stale error after detach',
          retryable: false,
          recovery_action: { kind: 'none' },
        },
      },
    })

    await transport.waitForIdle()

    expect(probeAttempts).toBe(2)
    expect(snapshotReloads).toBe(1)
    expect(errors).toEqual([])
    const newId = sub.getCurrentSubscriptionId()
    expect(newId).not.toBe(oldId)
    expect(subscribedCalls[1]).toEqual({
      topic: { kind: 'session_timeline', session_id: 'sess-rec' },
      subscriptionId: newId,
    })
    expect(subscribedCalls[1]).not.toHaveProperty('sinceSeq')

    // New stream starts fresh from seq 1
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: newId,
        daemon_instance_epoch: 3,
        seq: 1,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-rec',
            turn_id: 't2',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 1,
            delta: 'recovered',
          },
        },
      },
    })
    expect(events).toEqual([1])
    await transport.dispose()
  })

  it('routes unsolicited host ServerFrame::Error(cua_unsupported) without subscription_id to store alert while keeping CUA fail-closed', async () => {
    await i18n.changeLanguage('en')
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {}
      },
      invoke: async <T,>() => undefined as T,
    }

    const transport = new TauriTransport(bridge)
    await transport.ensureListenerReady()
    await useAppStore.getState().setClient(transport)
    useAppStore.setState({
      cuaSnapshot: {
        cua_run_id: 'cua-host-alert',
        session_id: 'sess-1',
        host_id: { kind: 'local_host' },
        target: { kind: 'builtin_browser', target_id: 't1', url: 'http://localhost:1420' },
        state: 'running_background',
        status_summary: 'Running background browser task',
        decision_prompt: null,
        started_at_ms: 1000,
        updated_at_ms: 2000,
      },
    })

    const host = document.createElement('div')
    document.body.appendChild(host)
    const root: Root = createRoot(host)
    await act(async () => {
      root.render(
        <TooltipProvider delayDuration={0}>
          <App autoBootstrap={false} macOverride={true} />
          <ToastHost />
        </TooltipProvider>,
      )
    })

    // Unsolicited host error with host-generated request_id and NO subscription_id
    await act(async () => {
      frameHandler!({
        payload: {
          type: 'error',
          request_id: 'host_shortcut_reg_01',
          subscription_id: null,
          error: {
            code: 'cua_unsupported',
            message: 'OS rejected Shift+Cmd+. global hotkey registration',
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        },
      })
    })

    // Must explicitly alert (Toast + role="alert" + assertive aria-live) AND keep CUA running_background!
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'err' && t.code === 'cua_unsupported')).toBe(true)
    expect(host.querySelector('[data-slot="host-alert"]')).not.toBeNull()
    expect(host.querySelector('[data-cua-state="running_background"]')).not.toBeNull()
    expect(host.querySelector('[data-cua-live]')!.textContent).toContain('capsule')

    await act(async () => root.unmount())
    host.remove()
  })

  it('handles host-pushed CommandAck(cua_emergency_stopped) across all 4 outcomes, avoids duplicate consumption for UI request_ids, and only marks paused/stopped on stopped', async () => {
    await i18n.changeLanguage('en')
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    let lastUiCommandReqId = ''
    let hostAckCount = 0

    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_command') {
          const frame = args?.frame as { request_id: string }
          lastUiCommandReqId = frame.request_id
          const res: ServerFrame = {
            type: 'command_ack',
            request_id: frame.request_id,
            result: {
              op: 'cua_emergency_stopped',
              ack: makeAck({ outcome: 'draining', affected_run_count: 2 }),
            },
          }
          return res as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    await transport.ensureListenerReady()
    await useAppStore.getState().setClient(transport)
    useAppStore.setState({
      cuaSnapshot: {
        cua_run_id: 'cua-hotkey',
        session_id: 'sess-1',
        host_id: { kind: 'local_host' },
        target: { kind: 'macos_app', bundle_id: 'com.apple.Safari', app_name: 'Safari', window_id: 9 },
        state: 'running_background',
        status_summary: 'Working in Safari',
        decision_prompt: null,
        started_at_ms: 1000,
        updated_at_ms: 2000,
      },
    })

    const host = document.createElement('div')
    document.body.appendChild(host)
    const root: Root = createRoot(host)
    await act(async () => {
      root.render(
        <TooltipProvider delayDuration={0}>
          <App autoBootstrap={false} macOverride={true} />
        </TooltipProvider>,
      )
    })

    // 1. UI-initiated command: echoing the same request_id on hex://server-frame MUST NOT double-consume!
    await act(async () => {
      await useAppStore.getState().emergencyStopCua()
    })
    expect(useAppStore.getState().lastCuaStopSource).toBe('ui_button')
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background') // draining MUST NOT mark paused!

    await act(async () => {
      frameHandler!({
        payload: {
          type: 'command_ack',
          request_id: lastUiCommandReqId,
          result: {
            op: 'cua_emergency_stopped',
            ack: makeAck({ outcome: 'stopped' }), // would flip state if mistakenly re-consumed!
          },
        },
      })
    })
    expect(useAppStore.getState().lastCuaStopSource).toBe('ui_button')
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')

    // 2. Host-pushed hotkey CommandAck: draining -> NOT paused
    await act(async () => {
      frameHandler!({
        payload: {
          type: 'command_ack',
          request_id: 'host_hotkey_draining',
          result: {
            op: 'cua_emergency_stopped',
            ack: makeAck({
              outcome: 'draining',
              scope: 'local_cua_and_browser_write_leases',
              affected_run_count: 3,
              state: 'paused_for_decision', // even if ack carries paused, draining MUST NOT mark paused!
            }),
          },
        },
      })
    })
    expect(useAppStore.getState().lastCuaStopSource).toBe('host_hotkey')
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')
    expect(host.querySelector('[data-cua-stop-outcome="draining"]')).not.toBeNull()
    expect(host.querySelector('[data-cua-state="paused_for_decision"]')).toBeNull()

    // 3. Host-pushed hotkey CommandAck: quarantined -> NOT ordinary paused, shows scope/count/reason
    await act(async () => {
      frameHandler!({
        payload: {
          type: 'command_ack',
          request_id: 'host_hotkey_quarantined',
          result: {
            op: 'cua_emergency_stopped',
            ack: makeAck({
              outcome: 'quarantined',
              scope: 'local_cua_and_browser_write_leases',
              affected_run_count: 2,
              cleanup: 'partial',
              reason: 'Helper process exit unconfirmed',
            }),
          },
        },
      })
    })
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')
    expect(host.querySelector('[data-cua-stop-outcome="quarantined"]')).not.toBeNull()
    expect(host.querySelector('[data-cua-stop-reason]')!.textContent).toContain('Helper process exit unconfirmed')
    expect(host.querySelector('[data-cua-state="paused_for_decision"]')).toBeNull()

    // 4. Host-pushed hotkey CommandAck: rejected -> fail-closed keeps running_background + InlineError
    await act(async () => {
      frameHandler!({
        payload: {
          type: 'command_ack',
          request_id: 'host_hotkey_rejected',
          result: {
            op: 'cua_emergency_stopped',
            ack: makeAck({
              outcome: 'rejected',
              scope: 'session_only',
              affected_run_count: 0,
              reason: 'Stop rejected by policy',
            }),
          },
        },
      })
    })
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')
    expect(host.querySelector('[data-cua-stop-outcome="rejected"]')).not.toBeNull()
    expect(host.querySelector('[data-cua-error]')).not.toBeNull()

    // 5. Host-pushed hotkey CommandAck: stopped -> ONLY outcome that transitions to paused_for_decision!
    await act(async () => {
      frameHandler!({
        payload: {
          type: 'command_ack',
          request_id: 'host_hotkey_stopped',
          result: {
            op: 'cua_emergency_stopped',
            ack: makeAck({
              outcome: 'stopped',
              scope: 'local_cua_and_browser_write_leases',
              affected_run_count: 2,
              frozen_within_ms: 14,
              state: 'paused_for_decision',
            }),
          },
        },
      })
    })
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('paused_for_decision')
    expect(host.querySelector('[data-cua-state="paused_for_decision"]')).not.toBeNull()
    expect(host.querySelector('[data-cua-stop-outcome="stopped"]')).not.toBeNull()
    expect(host.querySelector('[data-cua-stop-affected-label]')!.textContent).toContain('2')

    // Sanity check direct callback hook on standalone transport
    const standalone = new TauriTransport(bridge)
    standalone.setHostCommandAckHandler(() => {
      hostAckCount += 1
    })
    await standalone.ensureListenerReady()
    frameHandler!({
      payload: {
        type: 'command_ack',
        request_id: 'external_host_req',
        result: { op: 'cua_emergency_stopped', ack: makeAck() },
      },
    })
    expect(hostAckCount).toBe(1)

    await act(async () => root.unmount())
    host.remove()
  })

  it('prevents duplicate Shift+Cmd+. emergency_stop_cua on macOS Tauri desktop, while capsule button still sends command and never sends ack_cua_shortcut_ready', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {}
    const commands: string[] = []
    const bridge: TauriBridge = {
      listen: async () => () => {},
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_command') {
          const frame = args?.frame as { request_id: string; command: { op: string } }
          commands.push(frame.command.op)
          const res: ServerFrame = {
            type: 'command_ack',
            request_id: frame.request_id,
            result: {
              op: 'cua_emergency_stopped',
              ack: makeAck({ cua_run_id: 'cua-mac', frozen_within_ms: 25 }),
            },
          }
          return res as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    await useAppStore.getState().setClient(transport)
    useAppStore.setState({
      cuaSnapshot: {
        cua_run_id: 'cua-mac',
        session_id: 'sess-1',
        host_id: { kind: 'local_host' },
        target: { kind: 'macos_app', bundle_id: 'com.apple.Safari', app_name: 'Safari', window_id: 99 },
        state: 'running_background',
        status_summary: 'Navigating Safari',
        decision_prompt: null,
        started_at_ms: 1000,
        updated_at_ms: 2000,
      },
    })

    const host = document.createElement('div')
    document.body.appendChild(host)
    let root: Root | null = createRoot(host)
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <App autoBootstrap={false} macOverride={true} />
        </TooltipProvider>,
      )
    })

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: '>', code: 'Period', metaKey: true, shiftKey: true }))
    })
    expect(commands).toEqual([])

    const stopBtn = host.querySelector<HTMLButtonElement>('[data-cua-emergency-stop]')!
    expect(stopBtn).not.toBeNull()
    await act(async () => {
      stopBtn.click()
    })
    expect(commands).toEqual(['emergency_stop_cua'])
    expect(commands).not.toContain('ack_cua_shortcut_ready')

    await act(async () => root?.unmount())
    root = null
    host.remove()
  })

  it('enforces WorkspaceScope trust boundary in Tauri mode: blocks frontend-derived paths/drops, allows daemon-trusted scopes, and enforces D20 scope_id passthrough', async () => {
    await i18n.changeLanguage('en')
    const dispatchedCommands: Array<{ op: string; payload: Record<string, unknown> }> = []
    const trustedHash = 'a'.repeat(64)
    const trustedScope: WorkspaceScope = {
      kind: 'git_repo',
      scope_id: `git-${trustedHash}`,
      common_dir_hash: trustedHash,
      display_name: 'trusted-daemon-repo',
      branch: 'main',
      dirty_count: 0,
    }
    const debugStatus: DebugLogStatus = {
      enabled: true,
      total_bytes: 1_048_576,
      max_bytes: 50 * 1024 * 1024,
      global_bytes: 262_144,
      workspaces: [
        {
          workspace_scope_id: `git-${trustedHash}`,
          display_name: 'trusted-daemon-repo',
          bytes: 786_432,
          file_count: 3,
        },
      ],
    }

    const sessionSummary: SessionSummary = {
      session_id: 'sess-tauri-1',
      host_id: { kind: 'local_host' },
      title: 'Tauri Session',
      target: { kind: 'direct_bot', bot_id: 'bot-1' },
      workspace: { kind: 'unbound' },
      last_seq: 0,
      is_running: false,
      active_cua_state: null,
      created_at_ms: 1000,
      updated_at_ms: 1000,
    }
    const trustedSessionSummary: SessionSummary = {
      ...sessionSummary,
      session_id: 'sess-tauri-trusted',
      title: 'Trusted Repo Session',
      workspace: trustedScope,
    }

    const bridge: TauriBridge = {
      listen: async () => () => {},
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_command') {
          const frame = args?.frame as { request_id: string; command: Record<string, unknown> & { op: string } }
          dispatchedCommands.push({ op: frame.command.op, payload: frame.command })
          if (frame.command.op === 'bind_workspace' || frame.command.op === 'switch_workspace') {
            const res: ServerFrame = {
              type: 'command_ack',
              request_id: frame.request_id,
              result: {
                op: 'workspace_updated',
                session_id: 'sess-tauri-1',
                workspace: trustedScope,
                seq: 1,
              },
            }
            return res as T
          }
          if (frame.command.op === 'export_debug_bundle') {
            const res: ServerFrame = {
              type: 'command_ack',
              request_id: frame.request_id,
              result: {
                op: 'debug_bundle_exported',
                archive_path: '/tmp/trusted-redacted.tar.gz',
                bytes: 4096,
                redacted: true,
              },
            }
            return res as T
          }
          if (frame.command.op === 'clear_debug_logs') {
            const res: ServerFrame = {
              type: 'command_ack',
              request_id: frame.request_id,
              result: { op: 'debug_logs_cleared', freed_bytes: 786_432 },
            }
            return res as T
          }
        }
        if (cmd === 'hex_query') {
          const frame = args?.frame as { request_id: string; query: { op: string } }
          if (frame.query.op === 'load_session') {
            const res: ServerFrame = {
              type: 'query_result',
              request_id: frame.request_id,
              result: {
                op: 'session_loaded',
                snapshot: {
                  summary: { ...sessionSummary, workspace: trustedScope },
                  from_seq: 0,
                  head_seq: 1,
                  truncated: false,
                  entries: [],
                  active_turns: [],
                  active_cua: null,
                },
              },
            }
            return res as T
          }
          if (frame.query.op === 'debug_log_status') {
            const res: ServerFrame = {
              type: 'query_result',
              request_id: frame.request_id,
              result: { op: 'debug_log_status', status: debugStatus },
            }
            return res as T
          }
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    await useAppStore.getState().setClient(transport)
    useAppStore.setState({
      activeSessionId: 'sess-tauri-1',
      sessions: [sessionSummary, trustedSessionSummary],
      snapshots: {
        'sess-tauri-1': {
          summary: sessionSummary,
          from_seq: 0,
          head_seq: 0,
          truncated: false,
          entries: [],
          active_turns: [],
          active_cua: null,
        },
      },
      debugLogStatus: debugStatus,
    })

    const host = document.createElement('div')
    document.body.appendChild(host)
    const root: Root = createRoot(host)
    await act(async () => {
      root.render(
        <TooltipProvider delayDuration={0}>
          <App autoBootstrap={false} macOverride={true} />
          <ToastHost />
        </TooltipProvider>,
      )
    })

    // 1. Open workspace popover in Tauri mode -> exposes native Choose local folder button & host hint
    // (Behavior change from W1W-SCOPE-UI: previously showed a disabled manual path input + unsupported
    // notice before pick_and_bind_workspace existed; now exposes the native picker button and omits
    // manual raw-path inputs completely in Tauri desktop mode.)
    const wsBtn = host.querySelector<HTMLButtonElement>('[data-workspace-capsule]')!
    await act(async () => {
      wsBtn.click()
    })
    expect(document.querySelector('[data-workspace-pick-btn]')).not.toBeNull()
    expect(document.querySelector('[data-workspace-path-input]')).toBeNull()
    expect(document.querySelector('[data-slot="workspace-tauri-hint"]')).not.toBeNull()

    // 2. Dragging & dropping a folder in Tauri mode MUST NOT dispatch any command!
    const chatView = host.querySelector<HTMLElement>('[data-slot="chat-view"]')!
    await act(async () => {
      const dropEvent = new Event('drop', { bubbles: true, cancelable: true }) as unknown as DragEvent
      Object.defineProperty(dropEvent, 'dataTransfer', {
        value: { getData: () => 'file:///Users/dev/untrusted-repo', files: [] },
      })
      chatView.dispatchEvent(dropEvent)
    })
    expect(dispatchedCommands).toHaveLength(0)

    // 3. Directly invoking store.bindWorkspace / createNewSession with a forged git-<64hex> MUST fail closed with 0 IPC calls!
    const forgedScope = makeDemoWorkspaceFromPath('/Users/dev/forged-git-repo')
    expect(forgedScope.kind).toBe('git_repo')
    if (forgedScope.kind === 'git_repo') {
      expect(WORKSPACE_SCOPE_ID_RE.test(forgedScope.scope_id)).toBe(true)
    }
    await act(async () => {
      await useAppStore.getState().bindWorkspace('sess-tauri-1', forgedScope)
      await useAppStore.getState().createNewSession(undefined, forgedScope)
    })
    expect(dispatchedCommands).toHaveLength(0)

    // 4. Switching to an authoritative daemon-returned WorkspaceScope IS allowed!
    await act(async () => {
      await useAppStore.getState().bindWorkspace('sess-tauri-1', trustedScope)
    })
    expect(dispatchedCommands.map((c) => c.op)).toEqual(['bind_workspace'])

    // 5. D20 export/clear strictly rejects raw file paths and forwards only DebugLogStatus.workspaces[].workspace_scope_id!
    await act(async () => {
      await useAppStore.getState().exportDebugBundle('/Users/dev/raw-path')
      await useAppStore.getState().clearDebugLogs('/Users/dev/raw-path')
    })
    expect(dispatchedCommands.map((c) => c.op)).toEqual(['bind_workspace'])

    await act(async () => {
      await useAppStore.getState().exportDebugBundle(`git-${trustedHash}`)
      await useAppStore.getState().clearDebugLogs(`git-${trustedHash}`)
    })
    expect(dispatchedCommands[1]).toEqual({
      op: 'export_debug_bundle',
      payload: { op: 'export_debug_bundle', workspace_scope_id: `git-${trustedHash}` },
    })
    expect(dispatchedCommands[2]).toEqual({
      op: 'clear_debug_logs',
      payload: { op: 'clear_debug_logs', workspace_scope_id: `git-${trustedHash}` },
    })

    await act(async () => root.unmount())
    host.remove()
  })

  it('wires pick_and_bind_workspace (bound & silent cancel), hex://workspace-bound, ListBoundWorkspaces, UnbindWorkspace, D20 unbound rejection, and zero BindWorkspacePath', async () => {
    await i18n.changeLanguage('en')
    const hashA = 'b'.repeat(64)
    const hashB = 'c'.repeat(64)
    const hashC = 'd'.repeat(64)
    const initialScope: WorkspaceScope = {
      kind: 'git_repo',
      scope_id: `git-${hashA}`,
      common_dir_hash: hashA,
      display_name: 'initial-repo',
      branch: 'main',
      dirty_count: 0,
    }
    const pickedScope: WorkspaceScope = {
      kind: 'git_repo',
      scope_id: `git-${hashB}`,
      common_dir_hash: hashB,
      display_name: 'picked-repo',
      branch: 'feat/scope',
      dirty_count: 1,
    }
    const droppedScope: WorkspaceScope = {
      kind: 'directory',
      scope_id: `dir-${hashC}`,
      dir_hash: hashC,
      display_name: 'dropped-folder',
    }

    let boundList: WorkspaceScope[] = [initialScope]
    let currentSessionWorkspace: WorkspaceScope = { kind: 'unbound' }
    let pickMode: 'cancelled' | 'bound' = 'cancelled'
    let failNextUnbind = false
    let workspaceBoundHandler: ((ev: { payload: { scope: WorkspaceScope } }) => void) | null = null
    const invokeCalls: Array<{ cmd: string; args?: Record<string, unknown> }> = []
    const commandOps: string[] = []

    const makeSessionSummary = (ws: WorkspaceScope): SessionSummary => ({
      session_id: 'sess-scope-1',
      host_id: { kind: 'local_host' },
      title: 'Scope Session',
      target: { kind: 'direct_bot', bot_id: 'bot-1' },
      workspace: ws,
      last_seq: 1,
      is_running: false,
      active_cua_state: null,
      created_at_ms: 1000,
      updated_at_ms: 1000,
    })

    const debugStatus: DebugLogStatus = {
      enabled: true,
      total_bytes: 1024,
      max_bytes: 50_000_000,
      global_bytes: 256,
      workspaces: [
        { workspace_scope_id: `git-${hashA}`, display_name: 'initial-repo', bytes: 256, file_count: 1 },
        { workspace_scope_id: `git-${hashB}`, display_name: 'picked-repo', bytes: 256, file_count: 1 },
        { workspace_scope_id: `dir-${hashC}`, display_name: 'dropped-folder', bytes: 256, file_count: 1 },
      ],
    }

    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://workspace-bound') {
          workspaceBoundHandler = handler as unknown as (ev: { payload: { scope: WorkspaceScope } }) => void
        }
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        invokeCalls.push({ cmd, args })
        if (cmd === 'pick_and_bind_workspace') {
          // Security invariant: renderer MUST pass zero path arguments to pick_and_bind_workspace.
          expect(args).toBeUndefined()
          if (pickMode === 'cancelled') {
            return { status: 'cancelled' } as T
          }
          boundList = [pickedScope, ...boundList.filter((w) => w.kind === 'unbound' || w.scope_id !== pickedScope.scope_id)]
          return { status: 'bound', scope: pickedScope } as T
        }
        if (cmd === 'hex_stream_subscribe') {
          return (args?.subscriptionId as string) as T
        }
        if (cmd === 'hex_query') {
          const frame = args?.frame as { request_id: string; query: { op: string } }
          const op = frame.query.op
          const reply = (result: Extract<ServerFrame, { type: 'query_result' }>['result']): T =>
            ({ type: 'query_result', request_id: frame.request_id, result } as ServerFrame as T)
          if (op === 'protocol_info') {
            return reply({
              op: 'protocol_info',
              info: {
                protocol_version: 1,
                min_supported_version: 1,
                max_safe_js_integer: 9_007_199_254_740_991,
                daemon_instance_epoch: 1,
              },
              host: { kind: 'local_host' },
            })
          }
          if (op === 'list_bound_workspaces') return reply({ op: 'bound_workspaces', workspaces: boundList })
          if (op === 'list_sessions') return reply({ op: 'session_list', sessions: [makeSessionSummary(currentSessionWorkspace)] })
          if (op === 'load_session') {
            return reply({
              op: 'session_loaded',
              snapshot: {
                summary: makeSessionSummary(currentSessionWorkspace),
                from_seq: 0,
                head_seq: 1,
                truncated: false,
                entries: [],
                active_turns: [],
                active_cua: null,
              },
            })
          }
          if (op === 'list_bots') return reply({ op: 'bot_list', bots: [] })
          if (op === 'list_groups') return reply({ op: 'group_list', groups: [] })
          if (op === 'list_fallback_chains') return reply({ op: 'fallback_chain_list', chains: [] })
          if (op === 'list_backends') return reply({ op: 'backend_list', backends: [] })
          if (op === 'query_memories') return reply({ op: 'memory_list', entries: [] })
          if (op === 'get_usage_report') {
            return reply({
              op: 'usage_report',
              report: {
                window: 'twenty_four_hours',
                generated_at_ms: 1000,
                kpi: {
                  live_tok_per_sec: null,
                  live_tok_per_sec_sparkline: [],
                  total_input_tokens: 0,
                  total_output_tokens: 0,
                  total_cache_read_tokens: 0,
                  total_cache_write_tokens: 0,
                  estimated_cost_usd: null,
                  cost_source: 'exact',
                  primary_quota: null,
                  cache_hit_ratio: null,
                  avg_ttft_ms: 0,
                  total_active_generation_ms: 0,
                },
                series: [],
                attribution: [],
              },
            })
          }
          if (op === 'cua_global_snapshot') {
            return reply({
              op: 'cua_global_snapshot',
              snapshot: { instance_epoch: 1, active_run_count: 0, active_runs: [] },
            })
          }
          if (op === 'debug_log_status') return reply({ op: 'debug_log_status', status: debugStatus })
        }
        if (cmd === 'hex_command') {
          const frame = args?.frame as { request_id: string; command: Record<string, unknown> & { op: string } }
          commandOps.push(frame.command.op)
          const ack = (result: Extract<ServerFrame, { type: 'command_ack' }>['result']): T =>
            ({ type: 'command_ack', request_id: frame.request_id, result } as ServerFrame as T)
          if (frame.command.op === 'bind_workspace' || frame.command.op === 'switch_workspace') {
            currentSessionWorkspace = frame.command.workspace as WorkspaceScope
            return ack({ op: 'workspace_updated', session_id: 'sess-scope-1', workspace: currentSessionWorkspace, seq: 2 })
          }
          if (frame.command.op === 'unbind_workspace') {
            if (failNextUnbind) {
              return {
                type: 'error',
                request_id: frame.request_id,
                subscription_id: null,
                error: {
                  code: 'internal',
                  message: 'Simulated unbind failure',
                  retryable: true,
                  recovery_action: { kind: 'retry' },
                },
              } as ServerFrame as T
            }
            const targetId = frame.command.workspace_scope_id as string
            boundList = boundList.filter((w) => w.kind === 'unbound' || w.scope_id !== targetId)
            if (currentSessionWorkspace.kind !== 'unbound' && currentSessionWorkspace.scope_id === targetId) {
              currentSessionWorkspace = { kind: 'unbound' }
            }
            return ack({ op: 'workspace_unbound', workspace_scope_id: targetId })
          }
          if (frame.command.op === 'export_debug_bundle') {
            return ack({ op: 'debug_bundle_exported', archive_path: '/tmp/ok.tar.gz', bytes: 128, redacted: true })
          }
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    await useAppStore.getState().setClient(transport)
    await useAppStore.getState().bootstrap()

    // Bootstrap fetched ListBoundWorkspaces and attached hex://workspace-bound listener
    expect(useAppStore.getState().boundWorkspaces.map((w) => w.scope_id)).toEqual([`git-${hashA}`])
    expect(workspaceBoundHandler).not.toBeNull()

    const host = document.createElement('div')
    document.body.appendChild(host)
    const root: Root = createRoot(host)
    await act(async () => {
      root.render(
        <TooltipProvider delayDuration={0}>
          <App autoBootstrap={false} macOverride={true} />
          <ToastHost />
        </TooltipProvider>,
      )
    })

    // 1. User clicks Choose local folder and cancels native picker -> MUST close silently with 0 errors/toasts
    const wsBtn = host.querySelector<HTMLButtonElement>('[data-workspace-capsule]')!
    await act(async () => {
      wsBtn.click()
    })
    const pickBtn = document.querySelector<HTMLButtonElement>('[data-workspace-pick-btn]')!
    expect(pickBtn).not.toBeNull()
    await act(async () => {
      pickBtn.click()
    })
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(useAppStore.getState().snapshots['sess-scope-1']?.summary.workspace).toEqual({ kind: 'unbound' })

    // 2. User picks a folder and confirms -> authoritative scope binds to active session & boundWorkspaces
    pickMode = 'bound'
    await act(async () => {
      pickBtn.click()
    })
    expect(useAppStore.getState().boundWorkspaces.some((w) => w.scope_id === `git-${hashB}`)).toBe(true)
    expect(useAppStore.getState().snapshots['sess-scope-1']?.summary.workspace).toEqual(pickedScope)

    // 3. Host emits hex://workspace-bound (native OS drag-and-drop) -> updates boundWorkspaces & active session
    boundList = [droppedScope, ...boundList]
    await act(async () => {
      workspaceBoundHandler!({ payload: { scope: droppedScope } })
      await new Promise((r) => setTimeout(r, 15))
    })
    expect(useAppStore.getState().boundWorkspaces.some((w) => w.scope_id === `dir-${hashC}`)).toBe(true)
    expect(useAppStore.getState().snapshots['sess-scope-1']?.summary.workspace).toEqual(droppedScope)

    // 4. Unbind failure keeps state untouched and surfaces honest error toast
    failNextUnbind = true
    await act(async () => {
      const ok = await useAppStore.getState().unbindWorkspace(`dir-${hashC}`)
      expect(ok).toBe(false)
    })
    expect(useAppStore.getState().boundWorkspaces.some((w) => w.scope_id === `dir-${hashC}`)).toBe(true)
    expect(useAppStore.getState().snapshots['sess-scope-1']?.summary.workspace).toEqual(droppedScope)
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'err' && t.text.includes('Simulated unbind failure'))).toBe(true)

    // 5. Successful UnbindWorkspace removes scope, refreshes sessions & D20 rejects unbound scope_id!
    failNextUnbind = false
    const commandsBeforeD20 = commandOps.length
    await act(async () => {
      const ok = await useAppStore.getState().unbindWorkspace(`dir-${hashC}`)
      expect(ok).toBe(true)
    })
    expect(useAppStore.getState().boundWorkspaces.some((w) => w.scope_id === `dir-${hashC}`)).toBe(false)
    expect(useAppStore.getState().snapshots['sess-scope-1']?.summary.workspace).toEqual({ kind: 'unbound' })
    expect(commandOps.slice(commandsBeforeD20)).toEqual(['unbind_workspace'])

    // Even though debugStatus.workspaces still lists dir-${hashC} historical bytes, D20 MUST refuse it!
    const countBeforeRefusedD20 = commandOps.length
    await act(async () => {
      const res = await useAppStore.getState().exportDebugBundle(`dir-${hashC}`)
      expect(res).toBeNull()
      const cleared = await useAppStore.getState().clearDebugLogs(`dir-${hashC}`)
      expect(cleared).toBeNull()
    })
    expect(commandOps.length).toBe(countBeforeRefusedD20)

    // Still-bound workspace (`git-${hashB}`) remains allowed for D20 export!
    await act(async () => {
      const exported = await useAppStore.getState().exportDebugBundle(`git-${hashB}`)
      expect(exported?.redacted).toBe(true)
    })
    expect(commandOps[commandOps.length - 1]).toBe('export_debug_bundle')

    // 6. Security iron law: direct BindWorkspacePath from renderer fails closed with 0 IPC calls
    const invokesBeforeForbidden = invokeCalls.length
    await expect(
      transport.command({ op: 'bind_workspace_path', raw_path: '/Users/dev/forged' }),
    ).rejects.toMatchObject({ name: 'ProtocolErrorException', code: 'unauthorized' })
    expect(invokeCalls.length).toBe(invokesBeforeForbidden)
    expect(commandOps).not.toContain('bind_workspace_path')

    await act(async () => root.unmount())
    host.remove()
  })

  it('subscribes to cua_global_status, survives idle zero-snapshot and NotFound without tearing down, and delivers subsequent active CUA lifecycle events', async () => {
    await i18n.changeLanguage('en')
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    const subscribedTopics: Array<{ topic: Record<string, unknown>; subscriptionId: string }> = []
    const unsubscribedIds: string[] = []

    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_stream_subscribe') {
          const subId = args?.subscriptionId as string
          subscribedTopics.push({ topic: args?.topic as Record<string, unknown>, subscriptionId: subId })
          return subId as T
        }
        if (cmd === 'hex_stream_unsubscribe') {
          unsubscribedIds.push(args?.subscriptionId as string)
          return undefined as T
        }
        if (cmd === 'hex_query') {
          const frame = args?.frame as { request_id: string; query: { op: string } }
          const reply = (result: Extract<ServerFrame, { type: 'query_result' }>['result']): T =>
            ({ type: 'query_result', request_id: frame.request_id, result } as ServerFrame as T)
          switch (frame.query.op) {
            case 'protocol_info':
              return reply({
                op: 'protocol_info',
                info: {
                  protocol_version: 1,
                  min_supported_version: 1,
                  max_safe_js_integer: 9_007_199_254_740_991,
                  daemon_instance_epoch: 1,
                },
                host: { kind: 'local_host' },
              })
            case 'list_bound_workspaces':
              return reply({ op: 'bound_workspaces', workspaces: [] })
            case 'list_sessions':
              return reply({
                op: 'session_list',
                sessions: [
                  {
                    session_id: 'sess-cua-idle',
                    host_id: { kind: 'local_host' },
                    title: 'Idle CUA Session',
                    target: { kind: 'direct_bot', bot_id: 'bot-1' },
                    workspace: { kind: 'unbound' },
                    last_seq: 0,
                    is_running: false,
                    active_cua_state: null,
                    created_at_ms: 1000,
                    updated_at_ms: 1000,
                  },
                ],
              })
            case 'load_session':
              return reply({
                op: 'session_loaded',
                snapshot: {
                  summary: {
                    session_id: 'sess-cua-idle',
                    host_id: { kind: 'local_host' },
                    title: 'Idle CUA Session',
                    target: { kind: 'direct_bot', bot_id: 'bot-1' },
                    workspace: { kind: 'unbound' },
                    last_seq: 0,
                    is_running: false,
                    active_cua_state: null,
                    created_at_ms: 1000,
                    updated_at_ms: 1000,
                  },
                  from_seq: 0,
                  head_seq: 0,
                  truncated: false,
                  entries: [],
                  active_turns: [],
                  active_cua: null,
                },
              })
            case 'cua_global_snapshot':
              return reply({
                op: 'cua_global_snapshot',
                snapshot: { instance_epoch: 1, active_run_count: 0, active_runs: [] },
              })
            case 'list_bots':
              return reply({ op: 'bot_list', bots: [] })
            case 'list_groups':
              return reply({ op: 'group_list', groups: [] })
            case 'list_fallback_chains':
              return reply({ op: 'fallback_chain_list', chains: [] })
            case 'list_backends':
              return reply({ op: 'backend_list', backends: [] })
            case 'query_memories':
              return reply({ op: 'memory_list', entries: [] })
            case 'get_usage_report':
              return reply({
                op: 'usage_report',
                report: {
                  window: 'twenty_four_hours',
                  generated_at_ms: 1000,
                  kpi: {
                    live_tok_per_sec: null,
                    live_tok_per_sec_sparkline: [],
                    total_input_tokens: 0,
                    total_output_tokens: 0,
                    total_cache_read_tokens: 0,
                    total_cache_write_tokens: 0,
                    estimated_cost_usd: null,
                    cost_source: 'exact',
                    primary_quota: null,
                    cache_hit_ratio: null,
                    avg_ttft_ms: 0,
                    total_active_generation_ms: 0,
                  },
                  series: [],
                  attribution: [],
                },
              })
            case 'debug_log_status':
              return reply({
                op: 'debug_log_status',
                status: { enabled: false, total_bytes: 0, max_bytes: 50_000_000, global_bytes: 0, workspaces: [] },
              })
          }
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    await useAppStore.getState().setClient(transport)
    await useAppStore.getState().bootstrap()

    // Must subscribe strictly to `cua_global_status` (NEVER legacy single-run `cua_status`).
    const cuaSub = subscribedTopics.find((s) => s.topic.kind === 'cua_global_status')
    expect(cuaSub).toBeDefined()
    expect(subscribedTopics.some((s) => s.topic.kind === 'cua_status')).toBe(false)

    const host = document.createElement('div')
    document.body.appendChild(host)
    const root: Root = createRoot(host)
    await act(async () => {
      root.render(
        <TooltipProvider delayDuration={0}>
          <App autoBootstrap={false} macOverride={true} />
        </TooltipProvider>,
      )
    })

    // 1. Initial idle zero-snapshot arrives -> capsule stays hidden, zero errors
    await act(async () => {
      frameHandler!({
        payload: {
          type: 'stream_event',
          subscription_id: cuaSub!.subscriptionId,
          daemon_instance_epoch: 1,
          seq: 1,
          payload: {
            channel: 'cua_global_status',
            snapshot: { instance_epoch: 1, active_run_count: 0, active_runs: [] },
          },
        },
      })
    })
    expect(useAppStore.getState().cuaSnapshot).toBeNull()
    expect(useAppStore.getState().cuaGlobalSnapshot?.active_run_count).toBe(0)
    expect(host.querySelector('[data-slot="cua-capsule"]')).toBeNull()

    // 2. Defensive check: an idle NotFound error on CUA subscription MUST NOT unregister it or flash error!
    await act(async () => {
      frameHandler!({
        payload: {
          type: 'error',
          request_id: null,
          subscription_id: cuaSub!.subscriptionId,
          error: {
            code: 'not_found',
            message: 'No active CUA run',
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        },
      })
    })
    expect(unsubscribedIds).not.toContain(cuaSub!.subscriptionId)
    expect(useAppStore.getState().cuaError).toBeNull()

    // 3. Later real active CUA run arrives on the SAME subscription -> capsule & sidecar update live!
    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
      frameHandler!({
        payload: {
          type: 'stream_event',
          subscription_id: cuaSub!.subscriptionId,
          daemon_instance_epoch: 1,
          seq: 2,
          payload: {
            channel: 'cua_global_status',
            snapshot: {
              instance_epoch: 1,
              active_run_count: 1,
              active_runs: [
                {
                  cua_run_id: 'cua-live-99',
                  session_id: 'sess-cua-idle',
                  host_id: { kind: 'local_host' },
                  target: { kind: 'builtin_browser', target_id: 'tab-9', url: 'http://localhost:1420/live' },
                  state: 'running_background',
                  status_summary: 'Verifying checkout flow in background',
                  decision_prompt: null,
                  started_at_ms: 2000,
                  updated_at_ms: 2100,
                },
              ],
            },
          },
        },
      })
    })
    expect(useAppStore.getState().cuaSnapshot?.cua_run_id).toBe('cua-live-99')
    // Behavior change from W1-UX-POLISH P1-4: when sidecar is open, sidecar top bar exclusively hosts
    // CUA status (main-area floating capsule is hidden); closing sidecar reveals main-area capsule.
    expect(host.querySelector('[data-sidecar-cua-state="running_background"]')).not.toBeNull()
    expect(host.querySelector('[data-slot="cua-capsule"]')).toBeNull()
    await act(async () => {
      useAppStore.getState().setSidecarOpen(false)
    })
    expect(host.querySelector('[data-cua-state="running_background"]')).not.toBeNull()
    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
    })

    // 4. Run finishes and returns to idle zero-snapshot -> capsule & sidecar cleanly return to idle!
    await act(async () => {
      frameHandler!({
        payload: {
          type: 'stream_event',
          subscription_id: cuaSub!.subscriptionId,
          daemon_instance_epoch: 1,
          seq: 3,
          payload: {
            channel: 'cua_global_status',
            snapshot: { instance_epoch: 1, active_run_count: 0, active_runs: [] },
          },
        },
      })
    })
    expect(useAppStore.getState().cuaSnapshot).toBeNull()
    expect(host.querySelector('[data-slot="cua-capsule"]')).toBeNull()
    expect(host.querySelector('[data-slot="sidecar-cua-bar"]')).toBeNull()

    await act(async () => root.unmount())
    host.remove()
  })

  it('DemoTransport.query fails closed with ProtocolErrorException on unknown query op', async () => {
    const demo = new DemoTransport()
    try {
      let caught: unknown = null
      try {
        await demo.query({ op: 'unknown_future_query_op' } as unknown as QueryRequest)
      } catch (err) {
        caught = err
      }
      expect(caught).toBeInstanceOf(ProtocolErrorException)
      const protoErr = (caught as ProtocolErrorException).protocolError
      expect(protoErr).toEqual({
        code: 'unsupported',
        message: 'Unsupported query op in DemoTransport: unknown_future_query_op',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    } finally {
      demo.dispose()
    }
  })

  it('TauriTransport passes through Wave 1.5 / 2A browser_status & pty_output stream topics and new RPCs cleanly', async () => {
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    const subscribedTopics: unknown[] = []

    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_stream_subscribe') {
          subscribedTopics.push(args?.topic)
          return (args?.subscriptionId as string) as T
        }
        if (cmd === 'hex_query') {
          const frame = args?.frame as { request_id: string; query: QueryRequest }
          if (frame.query.op === 'get_upgrade_status') {
            const res: ServerFrame = {
              type: 'query_result',
              request_id: frame.request_id,
              result: {
                op: 'upgrade_status',
                status: {
                  current_version: '0.2.0',
                  phase: { kind: 'idle' },
                  trial_timeout_ms: 45_000,
                  snapshot_precheck: null,
                  updated_at_ms: 1000,
                },
              },
            }
            return res as T
          }
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge)
    const browserEvents: StreamPayload[] = []
    const ptyEvents: StreamPayload[] = []

    const upRes = await transport.query({ op: 'get_upgrade_status' })
    expect(upRes.op).toBe('upgrade_status')

    const bSub = await transport.subscribe(
      { kind: 'browser_status', session_id: 'sess-b1' },
      { onEvent: (p) => browserEvents.push(p) },
      { subscriptionId: 'sub_browser_1' },
    )
    const pSub = await transport.subscribe(
      { kind: 'pty_output', pty_session_id: 'pty-1' },
      { onEvent: (p) => ptyEvents.push(p) },
      { subscriptionId: 'sub_pty_1' },
    )

    expect(subscribedTopics).toEqual([
      { kind: 'browser_status', session_id: 'sess-b1' },
      { kind: 'pty_output', pty_session_id: 'pty-1' },
    ])

    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: 'sub_browser_1',
        daemon_instance_epoch: 1,
        seq: 1,
        payload: {
          channel: 'browser_status',
          event: {
            session_id: 'sess-b1',
            state: 'ready',
            latest_frame: null,
            cleanup: null,
            reason: null,
            updated_at_ms: 1001,
          },
        },
      },
    })
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: 'sub_pty_1',
        daemon_instance_epoch: 1,
        seq: 1,
        payload: {
          channel: 'pty_output',
          event: {
            kind: 'output_chunk',
            pty_session_id: 'pty-1',
            seq: 1,
            data: 'hello\n',
            backpressure: null,
            timestamp_ms: 1002,
          },
        },
      },
    })

    expect(browserEvents).toHaveLength(1)
    expect(browserEvents[0].channel).toBe('browser_status')
    expect(ptyEvents).toHaveLength(1)
    expect(ptyEvents[0].channel).toBe('pty_output')

    await bSub.unsubscribe()
    await pSub.unsubscribe()
    await transport.dispose()
  })
})
