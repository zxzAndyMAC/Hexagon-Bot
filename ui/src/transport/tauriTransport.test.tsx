import { afterEach, describe, expect, it } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { ServerFrame, StreamPayload } from '@hexagon/protocol-ts'
import { TauriTransport, type TauriBridge } from './tauriTransport'
import { ProtocolErrorException } from './client'
import { App } from '@/App'
import { useAppStore } from '@/store'
import { TooltipProvider } from '@/components/ui/tooltip'
import '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

describe('TauriTransport locked IPC contract (W1B-DESKTOP msg_0ddba6755512)', () => {
  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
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
              info: { protocol_version: 1, min_supported_version: 1, max_safe_js_integer: 9_007_199_254_740_991 },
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
              ack: { cua_run_id: 'cua-1', frozen_within_ms: 19, state: 'paused_for_decision', cleanup: 'confirmed' },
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

    // Subscribe two concurrent topics, one explicitly passing sinceSeq: 0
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

    // Listen MUST happen strictly before first hex_stream_subscribe
    expect(timeline[0]).toBe('listen:hex://server-frame')
    expect(timeline[1]).toBe('invoke:hex_stream_subscribe')
    expect(listenedEvents).toEqual(['hex://server-frame'])

    // Verify camelCase top-level args & sinceSeq: 0 preserved
    expect(subscribedArgs[0]).toEqual({ topic: { kind: 'usage_micro_card' }, subscriptionId: 'sub_usage_1' })
    expect(subscribedArgs[1]).toEqual({
      topic: { kind: 'session_timeline', session_id: 'sess-42' },
      subscriptionId: 'sub_sess_42',
      sinceSeq: 0,
    })

    // Emit duplicate / out-of-order frames across both topics to test per-subscription cursor isolation
    expect(frameHandler).not.toBeNull()
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: 'sub_sess_42',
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

  it('prevents duplicate Shift+Cmd+. emergency_stop_cua on macOS Tauri desktop, while capsule button still sends command', async () => {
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
              ack: { cua_run_id: 'cua-mac', frozen_within_ms: 25, state: 'paused_for_decision', cleanup: 'confirmed' },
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

    // Shift+Cmd+. on macOS Tauri desktop MUST NOT dispatch duplicate emergency_stop_cua from UI
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: '>', code: 'Period', metaKey: true, shiftKey: true }))
    })
    expect(commands).toEqual([])

    // Clicking the capsule Emergency Stop button MUST still dispatch emergency_stop_cua via hex_command
    const stopBtn = host.querySelector<HTMLButtonElement>('[data-cua-emergency-stop]')!
    expect(stopBtn).not.toBeNull()
    await act(async () => {
      stopBtn.click()
    })
    expect(commands).toEqual(['emergency_stop_cua'])

    await act(async () => root?.unmount())
    root = null
    host.remove()
  })
})
