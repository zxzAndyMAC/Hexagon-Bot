// Deterministic offline interactive login simulator for Demo mode (zero demoTransport.ts changes).
import {
  ProtocolErrorException,
  type BackendLoginEventHandlers,
  type BackendLoginExitReason,
  type BackendLoginSession,
} from '@/transport/client'

export interface DemoBackendLoginDriver {
  start: (backendId: string) => Promise<BackendLoginSession>
  write: (sessionId: string, input: string) => Promise<void>
  close: (sessionId: string) => Promise<void>
  subscribe: (handlers: BackendLoginEventHandlers) => Promise<() => void>
}

const utf8Encoder = new TextEncoder()

export function createDemoBackendLoginDriver(emitDelayMs = 15): DemoBackendLoginDriver {
  let seq = 0
  let activeSession: BackendLoginSession | null = null
  let exited = false
  let listener: BackendLoginEventHandlers | null = null
  const timers = new Set<ReturnType<typeof setTimeout>>()

  const clearTimers = () => {
    for (const timer of timers) clearTimeout(timer)
    timers.clear()
  }

  const schedule = (fn: () => void) => {
    const timer = setTimeout(() => {
      timers.delete(timer)
      fn()
    }, emitDelayMs)
    timers.add(timer)
  }

  const emitExit = (session: BackendLoginSession, reason: BackendLoginExitReason) => {
    if (exited || activeSession?.session_id !== session.session_id) return
    exited = true
    activeSession = null
    clearTimers()
    listener?.onExit({ session_id: session.session_id, backend_id: session.backend_id, reason })
  }

  return {
    subscribe: async (handlers) => {
      listener = handlers
      return () => {
        if (listener === handlers) listener = null
        clearTimers()
      }
    },

    start: async (backendId) => {
      if (activeSession) {
        throw new ProtocolErrorException({
          code: 'rate_limited',
          message: 'Another interactive login session is already active.',
          retryable: true,
          recovery_action: { kind: 'retry' },
        })
      }
      seq += 1
      exited = false
      const session: BackendLoginSession = { session_id: `demo-login-${backendId}-${seq}`, backend_id: backendId }
      activeSession = session
      const authUrl = `https://auth.hexagon.example/device?backend=${encodeURIComponent(backendId)}&code=HX-DEMO-2026`
      schedule(() => {
        if (exited || activeSession?.session_id !== session.session_id) return
        listener?.onOutput({
          session_id: session.session_id,
          backend_id: session.backend_id,
          chunk: `[demo] Interactive CLI/ACP login started for ${backendId}.\n[demo] Open the link below, then paste a device code or press Enter:\n${authUrl}`,
          urls: [authUrl],
        })
      })
      return session
    },

    write: async (sessionId, input) => {
      const session = activeSession
      if (!session || exited || session.session_id !== sessionId) return
      const byteLen = utf8Encoder.encode(input).length
      if (byteLen < 1 || byteLen > 1024) {
        throw new ProtocolErrorException({
          code: 'validation_failed',
          message: 'Input must be between 1 and 1024 UTF-8 bytes.',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      const trimmed = input.replace(/[\r\n]+$/g, '')
      const ack = trimmed
        ? `[demo] Received input (${trimmed.length} chars). Completing offline login...`
        : '[demo] Confirmation received. Completing offline login...'
      schedule(() => {
        if (exited || activeSession?.session_id !== session.session_id) return
        listener?.onOutput({
          session_id: session.session_id,
          backend_id: session.backend_id,
          chunk: `${ack}\n[demo] Session complete.`,
          urls: [],
        })
        schedule(() => emitExit(session, 'eof'))
      })
    },

    close: async (sessionId) => {
      const session = activeSession
      clearTimers()
      if (!session || session.session_id !== sessionId) return
      emitExit(session, 'closed')
    },
  }
}
