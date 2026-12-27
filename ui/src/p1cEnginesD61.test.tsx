// Wave P1-C Comprehensive Test Suite (`INV-P1BC-11`, `INV-P1BC-12`, `INV-P1BC-13`):
// 1. `ConnectionSupervisor` 5-state FSM, full-jitter backoff (`150ms..30_000ms`), `wake_epoch` racing, single-flight
// 2. `TauriTransport` same-epoch `lastSeq` resume vs changed-epoch `ResyncSnapshot` + `ConnectionStatusBanner`
//    recovery card + ZERO silent replay of unconfirmed non-idempotent write commands
// 3. Honest `AgentBackendStatus.execution_readiness` projection (OpenCode Ready, AuthRequired, InstallRequired,
//    Experimental, Devin UnsupportedUpstream grayed out, legacy undefined fallback)
// 4. D61 `ChatHeader` <-> `PtyDrawer` single-writer switch & return, busy lock, `cli_interop_delta`,
//    `auth_or_config_only` silent probe refresh, and Claude rule-drift new ContextEpoch prompt
// 5. `Tier0CliManifestSection` CRUD, client-side validation (relative paths, shell metacharacters, regex, env),
//    field preservation on edit, cancelable delete, stale-client race guard
// 6. `disposeTransport` & `setResyncHandler` state resets + 7-locale zero-CJK-leak verification
import { act, type ReactElement } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import type {
  AgentBackendStatus,
  CliAdapterManifest,
  CommandRequest,
  QueryRequest,
  ServerFrame,
} from '@hexagon/protocol-ts'
import i18n from './i18n'
import { useAppStore } from './store'
import {
  ConnectionSupervisor,
  DemoTransport,
  MAX_BACKOFF_MS,
  MIN_BACKOFF_MS,
  TauriTransport,
  WAKE_RACE_WINDOW_MS,
  computeFullJitterBackoffMs,
  type TauriBridge,
} from './transport'
import {
  isSafeTier0SessionIdRegex,
  validateCliAdapterManifestDraft,
} from './stores/enginesD61Slice'
import { ConnectionStatusBanner } from './components/shell/ConnectionStatusBanner'
import { EnginesCatalogTab } from './components/engines/EnginesCatalogTab'
import { EngineGuideDialog } from './components/engines/EngineGuideDialog'
import {
  engineComplianceNotice,
  isBackendDispatchReady,
  readinessBadgeMeta,
} from './components/engines/enginesHelpers'
import { Tier0CliManifestSection } from './components/engines/Tier0CliManifestSection'
import { ChatHeader } from './components/chat/ChatHeader'
import { ChatMessageItem } from './components/chat/ChatMessageItem'
import { PtyDrawer } from './components/shell/PtyDrawer'
import { TooltipProvider } from './components/ui/tooltip'
import enLocale from './i18n/locales/en.json'
import esLocale from './i18n/locales/es.json'
import frLocale from './i18n/locales/fr.json'
import jaLocale from './i18n/locales/ja.json'
import ptLocale from './i18n/locales/pt.json'
import zhCnLocale from './i18n/locales/zh-CN.json'
import zhTwLocale from './i18n/locales/zh-TW.json'

const mountedRoots: Array<{ root: Root; container: HTMLDivElement }> = []

async function mountNode(element: ReactElement): Promise<HTMLDivElement> {
  const container = document.createElement('div')
  document.body.appendChild(container)
  const root = createRoot(container)
  mountedRoots.push({ root, container })
  await act(async () => {
    root.render(<TooltipProvider>{element}</TooltipProvider>)
  })
  return container
}

function setNativeInputValue(input: HTMLInputElement, value: string): void {
  const descriptor = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')
  descriptor?.set?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
  input.dispatchEvent(new Event('change', { bubbles: true }))
}

function makeBackend(overrides: Partial<AgentBackendStatus>): AgentBackendStatus {
  return {
    backend_id: 'backend-test',
    host_id: { kind: 'local_host' },
    display_name: 'Test Engine',
    kind: 'acp',
    capabilities: {
      streaming: true,
      native_tools: true,
      mcp_injection: true,
      session_resume: true,
      multimodal_vision: false,
      exact_usage_tokens: true,
      quota_probe: false,
      cua_compatible: false,
      cancel_inflight: true,
    },
    orthogonal: {
      installation: {
        kind: 'available',
        resolved_path: '/opt/homebrew/bin/test',
        version: '1.0.0',
        binary_fingerprint: 'sha256:test',
      },
      auth: 'authenticated',
      protocol: { kind: 'acp' },
      profile_name: null,
      driver_version: '0.3.8',
      privilege_boundary: 'local_user_privilege',
      inspected_at_ms: 1765700000000,
    },
    ui_status: {
      primary: 'ready',
      sub_badges: [],
      cooling_down_until_ms: null,
    },
    available_models: ['model-a'],
    quota: null,
    credential_handle_id: null,
    dispatch_readiness: 'ready_direct',
    ...overrides,
  }
}

beforeEach(async () => {
  vi.useRealTimers()
  await i18n.changeLanguage('en')
  const demo = new DemoTransport()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
})

afterEach(async () => {
  while (mountedRoots.length > 0) {
    const item = mountedRoots.pop()!
    await act(async () => {
      item.root.unmount()
    })
    item.container.remove()
  }
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  vi.restoreAllMocks()
  vi.useRealTimers()
})

// ---------------------------------------------------------------------------
// 1. ConnectionSupervisor 5-state FSM & deterministic full-jitter backoff
// ---------------------------------------------------------------------------
describe('P1-6A ConnectionSupervisor 5-state FSM', () => {
  it('enforces full-jitter backoff bounds 150ms..30_000ms, monotonic wake_epoch racing, and single-flight tickets', () => {
    let now = 10_000
    // Deterministic RNG returning max bound (0.9999) for predictable verification
    const supervisor = new ConnectionSupervisor(1, {
      clock: () => now,
      rng: () => 0.9999,
    })

    expect(supervisor.state()).toEqual({ kind: 'connected', epoch: 1 })
    expect(computeFullJitterBackoffMs(0, () => 0)).toBe(MIN_BACKOFF_MS)
    expect(computeFullJitterBackoffMs(0, () => 0.999999)).toBe(MIN_BACKOFF_MS)
    expect(computeFullJitterBackoffMs(1, () => 0.999999)).toBe(300)
    expect(computeFullJitterBackoffMs(8, () => 0.999999)).toBe(MAX_BACKOFF_MS)
    expect(computeFullJitterBackoffMs(20, () => 0.999999)).toBe(MAX_BACKOFF_MS)

    // Connected -> BackoffWait
    expect(supervisor.disconnected(now)).toBe(true)
    expect(supervisor.state()).toEqual({ kind: 'backoff_wait', attempt: 0, next_delay_ms: 150 })
    // Not due yet
    expect(supervisor.beginAttempt(now + 100)).toBeNull()

    // Due at now + 150 -> single-flight ticket granted; second concurrent call returns null
    now += 150
    const ticket1 = supervisor.beginAttempt(now)
    expect(ticket1).not.toBeNull()
    expect(supervisor.beginAttempt(now)).toBeNull()

    // Failed attempt -> attempt 1 (cap 300ms)
    expect(supervisor.finish(ticket1!, null, now)).toBe('retry')
    expect(supervisor.state()).toEqual({ kind: 'backoff_wait', attempt: 1, next_delay_ms: 300 })

    // Sleep -> Sleeping
    supervisor.sleep()
    expect(supervisor.state()).toEqual({ kind: 'sleeping' })
    expect(supervisor.beginAttempt(now + 500)).toBeNull()

    // Wake with higher wake_epoch immediately enters WakeRacing(150ms) and resets backoff
    expect(supervisor.wake(1, now)).toBe(true)
    expect(supervisor.state()).toEqual({
      kind: 'wake_racing',
      wake_epoch: 1,
      deadline_ms: now + WAKE_RACE_WINDOW_MS,
    })
    // Stale or duplicate wake_epoch MUST be rejected
    expect(supervisor.wake(1, now + 5)).toBe(false)
    expect(supervisor.wake(0, now + 10)).toBe(false)

    // Same daemon epoch -> resume_from_last_seq
    const ticket2 = supervisor.beginAttempt(now)
    expect(ticket2).not.toBeNull()
    expect(supervisor.finish(ticket2!, 1, now + 20)).toBe('resume_from_last_seq')
    expect(supervisor.state()).toEqual({ kind: 'connected', epoch: 1 })

    // Wake with new daemon epoch -> resync_snapshot
    expect(supervisor.wake(2, now + 100)).toBe(true)
    const ticket3 = supervisor.beginAttempt(now + 100)
    expect(supervisor.finish(ticket3!, 2, now + 130)).toBe('resync_snapshot')
    expect(supervisor.state()).toEqual({ kind: 'connected', epoch: 2 })

    // Stopped rejects all transitions
    supervisor.stop()
    expect(supervisor.state()).toEqual({ kind: 'stopped' })
    expect(supervisor.wake(3, now + 200)).toBe(false)
    expect(supervisor.disconnected(now + 200)).toBe(false)
    expect(supervisor.beginAttempt(now + 200)).toBeNull()
  })
})

// ---------------------------------------------------------------------------
// 2. TauriTransport wake racing, same-epoch lastSeq resume vs epoch-change ResyncSnapshot,
//    ConnectionStatusBanner recovery card, and ZERO silent replay of non-idempotent writes
// ---------------------------------------------------------------------------
describe('P1-6A TauriTransport wake reconnect, recovery card, and write-safety (INV-P1BC-12)', () => {
  it('resumes by exact lastSeq on same daemon_instance_epoch without triggering ResyncSnapshot', async () => {
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    const subscribeCalls: Record<string, unknown>[] = []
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
          const frame = args?.frame as { request_id: string; query: { op: string } }
          if (frame.query.op === 'protocol_info') {
            return {
              type: 'query_result',
              request_id: frame.request_id,
              result: {
                op: 'protocol_info',
                info: {
                  protocol_version: 1,
                  min_supported_version: 1,
                  max_safe_js_integer: 9_007_199_254_740_991,
                  daemon_instance_epoch: 5,
                },
                host: { kind: 'local_host' },
              },
            } as T
          }
        }
        if (cmd === 'hex_stream_subscribe') {
          subscribeCalls.push(args ?? {})
          return (args?.subscriptionId as string) as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge, { recoveryPollDelayMs: 0 })
    transport.setResyncHandler(() => {
      resyncCount += 1
    })

    const sub = await transport.subscribe(
      { kind: 'session_timeline', session_id: 'sess-same-epoch' },
      { onEvent: () => {} },
    )
    const initialSubId = sub.getCurrentSubscriptionId()

    // Receive seq 42 on epoch 5 so transport locks daemonInstanceEpoch = 5 and lastSeq = 42
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: initialSubId,
        daemon_instance_epoch: 5,
        seq: 42,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-same-epoch',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 42,
            delta: 'hello',
          },
        },
      },
    })
    expect(sub.getLastSeq()).toBe(42)

    // Disconnect -> reconnects to SAME epoch 5
    frameHandler!({
      payload: {
        type: 'error',
        request_id: null,
        subscription_id: initialSubId,
        error: {
          code: 'backend_unavailable',
          message: 'brief local sleep',
          retryable: true,
          recovery_action: { kind: 'retry' },
        },
      },
    })

    await transport.waitForIdle()

    expect(resyncCount).toBe(0)
    expect(subscribeCalls).toHaveLength(2)
    expect(subscribeCalls[1]).toEqual({
      topic: { kind: 'session_timeline', session_id: 'sess-same-epoch' },
      subscriptionId: sub.getCurrentSubscriptionId(),
      sinceSeq: 42,
    })

    await transport.dispose()
  })

  it('handles hex://system-wake epoch change with ResyncSnapshot, renders ConnectionStatusBanner recovery card, and NEVER silently replays unconfirmed writes', async () => {
    let wakeHandler: ((ev: { payload: { wake_epoch: number } }) => void) | null = null
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    let now = 50_000
    let protocolInfoCalls = 0
    let writeCommandInvokes = 0
    const writeWaiter: { resolve: ((val: ServerFrame) => void) | null } = { resolve: null }
    const subscribeCalls: Record<string, unknown>[] = []
    let currentEpoch = 7

    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://system-wake') {
          wakeHandler = handler as unknown as (ev: { payload: { wake_epoch: number } }) => void
        } else if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_query') {
          const frame = args?.frame as { request_id: string; query: { op: string } }
          if (frame.query.op === 'protocol_info') {
            protocolInfoCalls += 1
            return {
              type: 'query_result',
              request_id: frame.request_id,
              result: {
                op: 'protocol_info',
                info: {
                  protocol_version: 1,
                  min_supported_version: 1,
                  max_safe_js_integer: 9_007_199_254_740_991,
                  daemon_instance_epoch: currentEpoch,
                },
                host: { kind: 'local_host' },
              },
            } as T
          }
          // Return empty valid responses for resync snapshot queries
          return {
            type: 'error',
            request_id: frame.request_id,
            subscription_id: null,
            error: {
              code: 'not_found',
              message: 'not mocked',
              retryable: false,
              recovery_action: { kind: 'none' },
            },
          } as T
        }
        if (cmd === 'hex_command') {
          writeCommandInvokes += 1
          return new Promise<T>((resolve) => {
            writeWaiter.resolve = (val) => resolve(val as T)
          })
        }
        if (cmd === 'hex_stream_subscribe') {
          subscribeCalls.push(args ?? {})
          return (args?.subscriptionId as string) as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge, {
      clock: () => now,
      recoveryPollDelayMs: 0,
    })

    await act(async () => {
      await useAppStore.getState().setClient(transport)
      await transport.ensureListenerReady()
    })

    const sub = await transport.subscribe(
      { kind: 'session_timeline', session_id: 'sess-wake' },
      { onEvent: () => {} },
    )
    // Lock daemonInstanceEpoch = 7
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: sub.getCurrentSubscriptionId(),
        daemon_instance_epoch: 7,
        seq: 10,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-wake',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 10,
            delta: 'before-sleep',
          },
        },
      },
    })

    // Start a non-idempotent write command that remains unconfirmed across sleep/wake
    const writePromise = transport
      .command({
        op: 'send_message',
        session_id: 'sess-wake',
        text: 'Apply migration',
        attachments: [],
        mentions: [],
        attachment_tokens: [],
        diff_annotations: [],
      })
      .catch(() => null)
    await Promise.resolve()
    expect(writeCommandInvokes).toBe(1)

    // Mount ConnectionStatusBanner
    const bannerEl = await mountNode(<ConnectionStatusBanner />)
    expect(bannerEl.querySelector('[data-slot="connection-recovery-card"]')).toBeNull()

    // System wakes up after 4.2s with daemon restarted (epoch 7 -> 8)
    now += 4_200
    currentEpoch = 8
    await act(async () => {
      wakeHandler!({ payload: { wake_epoch: 1 } })
      // Duplicate/stale wake_epoch MUST be ignored without causing a reconnect storm
      wakeHandler!({ payload: { wake_epoch: 1 } })
      wakeHandler!({ payload: { wake_epoch: 0 } })
      await transport.waitForIdle()
    })

    // CRITICAL INVARIANT (INV-P1BC-12): unconfirmed write command MUST NOT be silently replayed!
    expect(writeCommandInvokes).toBe(1)
    expect(protocolInfoCalls).toBe(1)
    // Resubscription after epoch change omits sinceSeq
    expect(subscribeCalls).toHaveLength(2)
    expect(subscribeCalls[1]).not.toHaveProperty('sinceSeq')

    // ConnectionStatusBanner renders dismissible cross-disconnect recovery card + unconfirmed write warning
    const recoveryCard = bannerEl.querySelector('[data-slot="connection-recovery-card"]')
    expect(recoveryCard).not.toBeNull()
    expect(recoveryCard!.getAttribute('data-recovery-resumed')).toBe('false')
    expect(recoveryCard!.getAttribute('data-recovery-unconfirmed-write')).toBe('true')
    expect(bannerEl.querySelector('[data-slot="connection-recovery-write-warning"]')).not.toBeNull()

    // Dismissing recovery card clears it cleanly
    await act(async () => {
      bannerEl.querySelector<HTMLButtonElement>('[data-connection-recovery-dismiss]')!.click()
    })
    expect(bannerEl.querySelector('[data-slot="connection-recovery-card"]')).toBeNull()

    // Settle pending write promise cleanly before teardown
    writeWaiter.resolve?.({
      type: 'error',
      request_id: 'c_done',
      subscription_id: null,
      error: {
        code: 'unknown_side_effect_in_flight',
        message: 'Command outcome unconfirmed',
        retryable: false,
        recovery_action: { kind: 'none' },
      },
    })
    await writePromise
  })

  it('interrupts an active backoff_wait timer immediately on higher wake_epoch without waiting full backoff', async () => {
    vi.useFakeTimers()
    let wakeHandler: ((ev: { payload: { wake_epoch: number } }) => void) | null = null
    let frameHandler: ((ev: { payload: ServerFrame }) => void) | null = null
    let probeCount = 0
    let allowRecover = false

    const bridge: TauriBridge = {
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        if (event === 'hex://system-wake') {
          wakeHandler = handler as unknown as (ev: { payload: { wake_epoch: number } }) => void
        } else if (event === 'hex://server-frame') {
          frameHandler = handler as unknown as (ev: { payload: ServerFrame }) => void
        }
        return () => {}
      },
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>) => {
        if (cmd === 'hex_query') {
          const frame = args?.frame as { request_id: string; query: { op: string } }
          if (frame.query.op === 'protocol_info') {
            probeCount += 1
            if (!allowRecover) {
              return {
                type: 'error',
                request_id: frame.request_id,
                subscription_id: null,
                error: {
                  code: 'backend_unavailable',
                  message: 'sleeping',
                  retryable: true,
                  recovery_action: { kind: 'retry' },
                },
              } as T
            }
            return {
              type: 'query_result',
              request_id: frame.request_id,
              result: {
                op: 'protocol_info',
                info: {
                  protocol_version: 1,
                  min_supported_version: 1,
                  max_safe_js_integer: 9_007_199_254_740_991,
                  daemon_instance_epoch: 9,
                },
                host: { kind: 'local_host' },
              },
            } as T
          }
        }
        if (cmd === 'hex_stream_subscribe') {
          return (args?.subscriptionId as string) as T
        }
        return undefined as T
      },
    }

    const transport = new TauriTransport(bridge, { rng: () => 0.999999 })
    await transport.ensureListenerReady()
    const sub = await transport.subscribe(
      { kind: 'session_timeline', session_id: 'sess-backoff-wake' },
      { onEvent: () => {} },
    )
    // Lock epoch = 9
    frameHandler!({
      payload: {
        type: 'stream_event',
        subscription_id: sub.getCurrentSubscriptionId(),
        daemon_instance_epoch: 9,
        seq: 3,
        payload: {
          channel: 'session_delta',
          delta: {
            kind: 'text_delta',
            session_id: 'sess-backoff-wake',
            turn_id: 't1',
            bot_id: 'b1',
            attempt_epoch: 1,
            seq: 3,
            delta: 'ok',
          },
        },
      },
    })

    // Trigger disconnect -> first probe fails and enters backoff_wait (attempt 1 -> 300ms)
    frameHandler!({
      payload: {
        type: 'error',
        request_id: null,
        subscription_id: sub.getCurrentSubscriptionId(),
        error: {
          code: 'backend_unavailable',
          message: 'host sleep',
          retryable: true,
          recovery_action: { kind: 'retry' },
        },
      },
    })

    // Flush microtasks so attempt 0 fails and enters backoff_wait
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
    expect(probeCount).toBe(1)
    expect(transport.getConnectionSupervisorState().kind).toBe('backoff_wait')

    // Higher wake_epoch interrupts backoff timer immediately without advancing timers!
    allowRecover = true
    wakeHandler!({ payload: { wake_epoch: 1 } })
    await transport.waitForIdle()

    expect(probeCount).toBe(2)
    expect(transport.getConnectionSupervisorState()).toEqual({ kind: 'connected', epoch: 9 })
    await transport.dispose()
  })
})

// ---------------------------------------------------------------------------
// 3. Honest AgentBackendStatus.execution_readiness projection (INV-P1BC-11)
// ---------------------------------------------------------------------------
describe('P1-6A Honest execution_readiness projection (OpenCode Ready, Devin UnsupportedUpstream)', () => {
  it('renders all 5 execution_readiness variants honestly, grays out Devin, and keeps legacy fallback intact', async () => {
    const openCodeReady = makeBackend({
      backend_id: 'opencode-acp',
      display_name: 'OpenCode',
      brand_key: 'opencode',
      execution_readiness: { kind: 'ready' },
    })
    const authNeeded = makeBackend({
      backend_id: 'codex-auth',
      display_name: 'Codex CLI',
      kind: 'cli',
      ui_status: { primary: 'unauthenticated', sub_badges: [] },
      dispatch_readiness: 'needs_login',
      execution_readiness: {
        kind: 'auth_required',
        login_hint: 'Run codex login to sign in locally.',
      },
    })
    const installNeeded = makeBackend({
      backend_id: 'gemini-install',
      display_name: 'Gemini CLI',
      kind: 'cli',
      orthogonal: {
        installation: { kind: 'missing' },
        auth: 'unknown',
        protocol: { kind: 'unknown' },
        driver_version: '0.3.8',
        privilege_boundary: 'local_user_privilege',
        inspected_at_ms: 1765700000000,
      },
      ui_status: { primary: 'not_installed', sub_badges: [] },
      dispatch_readiness: 'not_installed',
      execution_readiness: { kind: 'install_required' },
    })
    const experimentalEngine = makeBackend({
      backend_id: 'exp-acp',
      display_name: 'Experimental ACP',
      execution_readiness: {
        kind: 'experimental',
        caveat: 'Session compaction is still experimental.',
      },
    })
    // Even if legacy ui_status/dispatch_readiness falsely say ready, unsupported_upstream MUST override and NEVER show green!
    const devinBlocked = makeBackend({
      backend_id: 'devin-acp',
      display_name: 'Devin CLI',
      brand_key: 'devin',
      ui_status: { primary: 'ready', sub_badges: [] },
      dispatch_readiness: 'ready_direct',
      execution_readiness: {
        kind: 'unsupported_upstream',
        reason: 'Shared devin daemon isolation unverified',
      },
    })
    const legacyEngine = makeBackend({
      backend_id: 'legacy-cli',
      display_name: 'Legacy CLI',
      execution_readiness: undefined,
    })

    expect(isBackendDispatchReady(openCodeReady)).toBe(true)
    expect(isBackendDispatchReady(authNeeded)).toBe(false)
    expect(isBackendDispatchReady(installNeeded)).toBe(false)
    expect(isBackendDispatchReady(experimentalEngine)).toBe(true)
    expect(isBackendDispatchReady(devinBlocked)).toBe(false)
    expect(isBackendDispatchReady(legacyEngine)).toBe(true)
    expect(readinessBadgeMeta(devinBlocked, (k) => i18n.t(k)).dot).toBe('off')
    expect(readinessBadgeMeta(openCodeReady, (k) => i18n.t(k)).dot).toBe('on')

    const onOpenGuide = vi.fn()
    const el = await mountNode(
      <EnginesCatalogTab
        filteredBackends={[
          openCodeReady,
          authNeeded,
          installNeeded,
          experimentalEngine,
          devinBlocked,
          legacyEngine,
        ]}
        onOpenGuide={onOpenGuide}
      />,
    )

    // OpenCode renders green Ready
    const ocCard = el.querySelector('[data-backend-card="opencode-acp"]')!
    expect(ocCard.getAttribute('data-execution-readiness')).toBe('ready')
    expect(ocCard.querySelector('[data-readiness-dot="ready"]')).not.toBeNull()

    // AuthRequired shows login_hint and primary login button
    const authCard = el.querySelector('[data-backend-card="codex-auth"]')!
    expect(authCard.textContent).toContain('Run codex login to sign in locally.')
    expect(authCard.querySelector('[data-open-guide-btn="codex-auth"]')?.getAttribute('data-variant')).toBe('primary')

    // Experimental shows caveat
    const expCard = el.querySelector('[data-backend-card="exp-acp"]')!
    expect(expCard.textContent).toContain('Session compaction is still experimental.')

    // Devin is honestly grayed out, disabled for dispatch, NEVER green, never mentions wss://api.devin.ai
    const devinCard = el.querySelector('[data-backend-card="devin-acp"]')!
    expect(devinCard.getAttribute('data-execution-readiness')).toBe('unsupported_upstream')
    expect(devinCard.getAttribute('data-dispatch-disabled')).toBe('true')
    expect(devinCard.querySelector('[data-readiness-dot="ready"]')).toBeNull()
    expect(devinCard.querySelector('[data-readiness-dot="off"]')).not.toBeNull()
    expect(devinCard.textContent).toContain('Shared devin daemon isolation unverified')
    expect(devinCard.textContent).not.toContain('wss://')

    // Clicking View Details opens EngineGuideDialog showing unsupported_upstream reason with 0 install/login actions
    await act(async () => {
      devinCard.querySelector<HTMLButtonElement>('[data-open-guide-btn="devin-acp"]')!.click()
    })
    expect(onOpenGuide).toHaveBeenCalledWith(devinBlocked)

    await mountNode(<EngineGuideDialog target={devinBlocked} onClose={vi.fn()} />)
    const dialog = document.querySelector('[data-slot="engine-guide-dialog"]')!
    expect(dialog.querySelector('[data-guide-primary-flow="unsupported_upstream"]')).not.toBeNull()
    expect(dialog.querySelector('[data-guide-unsupported-reason]')?.textContent).toContain(
      'Shared devin daemon isolation unverified',
    )
    expect(dialog.querySelector('[data-guide-request-install]')).toBeNull()
    expect(dialog.querySelector('[data-guide-interactive-login-btn]')).toBeNull()
    expect(dialog.textContent).not.toContain('wss://api.devin.ai')

    // Verify DemoP1cController provides authentic OpenCode (ready) + Devin (unsupported_upstream) samples
    const demoSamples = (useAppStore.getState().client as DemoTransport).p1c.getOpenCodeAndDevinSamples()
    expect(demoSamples.find((b) => b.backend_id === 'opencode-acp')?.execution_readiness).toEqual({ kind: 'ready' })
    expect(demoSamples.find((b) => b.backend_id === 'devin-acp')?.execution_readiness?.kind).toBe(
      'unsupported_upstream',
    )
  })

  it('V42-C7: renders centralized Gemini CLI (2026-06-18 Antigravity migration) and OpenCode (Google AI Ultra unpaid terms) compliance notices in both EnginesCatalogTab and EngineGuideDialog', async () => {
    const geminiCli = makeBackend({
      backend_id: 'gemini-cli',
      display_name: 'Gemini CLI',
      brand_key: 'gemini',
      kind: 'acp',
      execution_readiness: { kind: 'auth_required', login_hint: 'Configure Gemini API Key or Vertex AI.' },
    })
    const openCode = makeBackend({
      backend_id: 'opencode-acp',
      display_name: 'OpenCode',
      brand_key: 'opencode',
      kind: 'acp',
      execution_readiness: { kind: 'ready' },
    })
    const agyEngine = makeBackend({
      backend_id: 'agy',
      display_name: 'Antigravity',
      brand_key: 'antigravity',
      kind: 'acp',
      execution_readiness: { kind: 'ready' },
    })
    const geminiDirectApi = makeBackend({
      backend_id: 'gemini-api',
      display_name: 'Gemini API',
      brand_key: 'gemini',
      kind: 'direct_llm',
      execution_readiness: { kind: 'ready' },
    })

    // Centralized helper maps ONLY native Gemini CLI & OpenCode (never Agy or Direct LLM API)
    expect(engineComplianceNotice(geminiCli)?.id).toBe('gemini_cli_migration')
    expect(engineComplianceNotice(openCode)?.id).toBe('opencode_google_unpaid_terms')
    expect(engineComplianceNotice(agyEngine)).toBeNull()
    expect(engineComplianceNotice(geminiDirectApi)).toBeNull()

    // 1. EnginesCatalogTab cards
    const catalogEl = await mountNode(
      <EnginesCatalogTab
        filteredBackends={[geminiCli, openCode, agyEngine, geminiDirectApi]}
        onOpenGuide={vi.fn()}
      />,
    )

    const geminiCardNotice = catalogEl.querySelector<HTMLElement>(
      '[data-backend-card="gemini-cli"] [data-engine-compliance-notice="gemini_cli_migration"]',
    )!
    expect(geminiCardNotice).not.toBeNull()
    expect(geminiCardNotice.textContent).toContain('2026-06-18')
    expect(geminiCardNotice.textContent).toContain('Antigravity (agy)')
    expect(geminiCardNotice.textContent).toContain('Gemini API Key')
    expect(geminiCardNotice.textContent).toContain('Vertex AI')

    const openCodeCardNotice = catalogEl.querySelector<HTMLElement>(
      '[data-backend-card="opencode-acp"] [data-engine-compliance-notice="opencode_google_unpaid_terms"]',
    )!
    expect(openCodeCardNotice).not.toBeNull()
    expect(openCodeCardNotice.textContent).toContain('Google AI Ultra')
    expect(openCodeCardNotice.textContent).toContain('Google Unpaid Services')
    expect(openCodeCardNotice.textContent).toContain('API Key')

    expect(
      catalogEl.querySelector('[data-backend-card="agy"] [data-engine-compliance-notice]'),
    ).toBeNull()
    expect(
      catalogEl.querySelector('[data-backend-card="gemini-api"] [data-engine-compliance-notice]'),
    ).toBeNull()

    // 2. EngineGuideDialog for Gemini CLI
    await mountNode(<EngineGuideDialog target={geminiCli} onClose={vi.fn()} />)
    const geminiGuideNotice = document.querySelector<HTMLElement>(
      '[data-slot="engine-guide-dialog"] [data-guide-compliance-notice="gemini_cli_migration"]',
    )!
    expect(geminiGuideNotice).not.toBeNull()
    expect(geminiGuideNotice.textContent).toContain('2026-06-18')
    expect(geminiGuideNotice.textContent).toContain('Antigravity (agy)')

    // 3. EngineGuideDialog for OpenCode (also check zh-CN rendering)
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    await mountNode(<EngineGuideDialog target={openCode} onClose={vi.fn()} />)
    const openCodeGuideNotice = document.querySelector<HTMLElement>(
      '[data-slot="engine-guide-dialog"] [data-guide-compliance-notice="opencode_google_unpaid_terms"]',
    )!
    expect(openCodeGuideNotice).not.toBeNull()
    expect(openCodeGuideNotice.textContent).toContain('Google AI Ultra')
    expect(openCodeGuideNotice.textContent).toContain('Google Unpaid Services')
    expect(openCodeGuideNotice.textContent).toContain('API Key')
  })
})

// ---------------------------------------------------------------------------
// 4. D61 Single-Writer Chat <-> Native CLI switch, busy lock, reconciliation, Claude drift
// ---------------------------------------------------------------------------
describe('P1-6B D61 ChatHeader <-> PtyDrawer single-writer switch & exit reconciliation (INV-P1BC-13)', () => {
  it('transitions through single-writer lease states, prevents concurrent duplicate switches, handles auth_or_config_only, cli_interop_delta, and Claude rule-drift new ContextEpoch', async () => {
    const st = useAppStore.getState()
    const sid = st.activeSessionId!
    const snap = st.snapshots[sid]!
    const bot = st.bots[0]!
    const demo = st.client as DemoTransport

    const headerEl = await mountNode(
      <ChatHeader
        sessionId={sid}
        sessionTitle={snap.summary.title}
        isColdStart={false}
        isStreaming={false}
        target={{ kind: 'direct_bot', bot_id: bot.bot_id }}
        targetName={bot.display_name}
        activeBot={bot}
        activeGroup={null}
        activeGroupMembers={[]}
        workspace={snap.summary.workspace}
        trustedWorkspaces={st.boundWorkspaces}
        isTauriMode={false}
        openPopover={null}
        onOpenPopoverChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        onPickTarget={() => {}}
      />,
    )
    const ptyEl = await mountNode(<PtyDrawer />)

    // Initially structured_active -> Switch to Native CLI button enabled
    const toggleBtn = headerEl.querySelector<HTMLButtonElement>('[data-d61-cli-toggle-btn]')!
    expect(toggleBtn).not.toBeNull()
    expect(toggleBtn.disabled).toBe(false)
    expect(toggleBtn.getAttribute('data-d61-lease-state')).toBe('structured_active')

    // Intercept command to verify busy lock prevents duplicate concurrent switch_to_cli_pty calls
    let switchCommandCalls = 0
    let releaseSwitch: (() => void) | null = null
    const origCommand = demo.command.bind(demo)
    const commandSpy = vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest) => {
      if (req.op === 'switch_to_cli_pty') {
        switchCommandCalls += 1
        await new Promise<void>((resolve) => {
          releaseSwitch = resolve
        })
      }
      return origCommand(req)
    })

    // Fire two concurrent switch clicks -> only ONE switch_to_cli_pty command dispatched!
    await act(async () => {
      toggleBtn.click()
      toggleBtn.click()
    })
    expect(switchCommandCalls).toBe(1)
    expect(useAppStore.getState().cliLeasePhaseBySession[sid]).toBe('quiescing_for_cli')
    expect(headerEl.querySelector<HTMLButtonElement>('[data-d61-cli-toggle-btn]')!.disabled).toBe(true)

    await act(async () => {
      releaseSwitch?.()
      await Promise.resolve()
    })
    commandSpy.mockRestore()

    // Now cli_pty_owner and PtyDrawer is open with single-writer lease bar
    expect(useAppStore.getState().cliLeasePhaseBySession[sid]).toBe('cli_pty_owner')
    expect(useAppStore.getState().ptyDrawerOpen).toBe(true)
    expect(ptyEl.querySelector('[data-slot="pty-d61-lease-bar"]')).not.toBeNull()

    // Scenario A: auth_or_config_only -> refreshes backend probe silently without adding timeline entry
    demo.p1c.setNextReconcileScenario(sid, 'auth_or_config_only')
    const entriesBeforeAuthOnly = useAppStore.getState().snapshots[sid]!.entries.length
    const probeSpy = vi.spyOn(useAppStore.getState(), 'probeAllBackends')

    await act(async () => {
      ptyEl.querySelector<HTMLButtonElement>('[data-pty-return-to-chat-btn]')!.click()
    })
    expect(useAppStore.getState().cliLeasePhaseBySession[sid]).toBe('structured_active')
    expect(probeSpy).toHaveBeenCalledTimes(1)
    expect(useAppStore.getState().snapshots[sid]!.entries.length).toBe(entriesBeforeAuthOnly)
    expect(headerEl.querySelector('[data-slot="claude-drift-epoch-banner"]')).toBeNull()
    probeSpy.mockRestore()

    // Scenario B: Claude rule/permission drift -> appends cli_interop_delta AND shows explicit ContextEpoch prompt
    await act(async () => {
      headerEl.querySelector<HTMLButtonElement>('[data-d61-cli-toggle-btn]')!.click()
    })
    expect(useAppStore.getState().cliLeasePhaseBySession[sid]).toBe('cli_pty_owner')

    demo.p1c.setNextReconcileScenario(sid, 'claude_rule_drift')
    await act(async () => {
      headerEl.querySelector<HTMLButtonElement>('[data-d61-cli-toggle-btn]')!.click()
    })
    expect(useAppStore.getState().cliLeasePhaseBySession[sid]).toBe('structured_active')

    // Verify cli_interop_delta entry appended to snapshot and renders cleanly in ChatMessageItem
    const entries = useAppStore.getState().snapshots[sid]!.entries
    const deltaEntry = entries.find((e) => e.kind.kind === 'cli_interop_delta')
    expect(deltaEntry).toBeDefined()
    const msgEl = await mountNode(
      <ChatMessageItem
        entry={deltaEntry!}
        sessionId={sid}
        isGroupChat={false}
        isGroupedContinuation={false}
        spacingClass=""
        spacingKind="first"
        retryPrompt={null}
        liveTurnActive={false}
        switched={false}
        bots={useAppStore.getState().bots}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
      />,
    )
    expect(msgEl.querySelector('[data-entry-kind="cli_interop_delta"]')).not.toBeNull()
    expect(msgEl.querySelector('[data-cli-interop-epoch-caveat]')).not.toBeNull()

    // Verify explicit Claude drift banner renders in ChatHeader and 1-click triggers rotate_context_epoch with UUIDv7
    const driftBanner = headerEl.querySelector('[data-slot="claude-drift-epoch-banner"]')
    expect(driftBanner).not.toBeNull()
    const rotateSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      driftBanner!.querySelector<HTMLButtonElement>('[data-claude-drift-rotate-btn]')!.click()
    })
    const rotateCall = rotateSpy.mock.calls.find(([c]) => c.op === 'rotate_context_epoch')?.[0]
    expect(rotateCall).toBeDefined()
    if (rotateCall && rotateCall.op === 'rotate_context_epoch') {
      expect(rotateCall.command_id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/)
    }
    expect(headerEl.querySelector('[data-slot="claude-drift-epoch-banner"]')).toBeNull()
  })

  it('honestly disables Switch to Native CLI when session backend is direct_llm only and no Tier 0 manifest is enabled', async () => {
    const st = useAppStore.getState()
    const sid = st.activeSessionId!
    const snap = st.snapshots[sid]!
    const apiOnlyBot = { ...st.bots[0]!, fallback_chain_id: 'chain-api-only' }
    await act(async () => {
      useAppStore.setState({
        cliAdapterManifests: [],
        cliAdapterManifestsLoaded: true,
        fallbackChains: [
          ...st.fallbackChains,
          {
            chain_id: 'chain-api-only',
            name: 'API Only',
            shared: false,
            updated_at_ms: Date.now(),
            slots: [
              {
                backend_id: 'anthropic-api',
                model_id: 'claude-sonnet-4-5',
                health: { kind: 'ready' },
              },
            ],
          },
        ],
      })
    })

    const headerEl = await mountNode(
      <ChatHeader
        sessionId={sid}
        sessionTitle={snap.summary.title}
        isColdStart={false}
        isStreaming={false}
        target={{ kind: 'direct_bot', bot_id: apiOnlyBot.bot_id }}
        targetName={apiOnlyBot.display_name}
        activeBot={apiOnlyBot}
        activeGroup={null}
        activeGroupMembers={[]}
        workspace={snap.summary.workspace}
        trustedWorkspaces={st.boundWorkspaces}
        isTauriMode={false}
        openPopover={null}
        onOpenPopoverChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        onPickTarget={() => {}}
      />,
    )

    const toggleBtn = headerEl.querySelector<HTMLButtonElement>('[data-d61-cli-toggle-btn]')!
    expect(toggleBtn.disabled).toBe(true)
  })
})

// ---------------------------------------------------------------------------
// 5. Tier0CliManifestSection CRUD, client-side validation, and race guards
// ---------------------------------------------------------------------------
describe('P1-6B Tier0CliManifestSection CRUD & security validation', () => {
  it('validates paths, shell metacharacters, regex, env allowlist, and executes full Add / Edit / Toggle / Delete CRUD', async () => {
    // Pure validator checks
    expect(isSafeTier0SessionIdRegex('^[A-Za-z0-9_-]+$')).toBe(true)
    expect(isSafeTier0SessionIdRegex('^(a+)+$')).toBe(false)
    expect(
      validateCliAdapterManifestDraft({
        manifest_id: 'bad-rel',
        display_name: 'Bad Relative',
        bin_path: './bin/cli',
        new_args: [],
        resume_args: [],
        env_allowlist: ['LANG'],
      })?.code,
    ).toBe('invalid_bin_path')
    expect(
      validateCliAdapterManifestDraft({
        manifest_id: 'bad-shell',
        display_name: 'Bad Shell',
        bin_path: '/usr/bin/cli;rm',
        new_args: [],
        resume_args: [],
        env_allowlist: ['LANG'],
      })?.code,
    ).toBe('invalid_bin_path')
    expect(
      validateCliAdapterManifestDraft({
        manifest_id: 'bad-env',
        display_name: 'Bad Env',
        bin_path: '/usr/local/bin/cli',
        new_args: [],
        resume_args: [],
        env_allowlist: ['OPENAI_API_KEY'],
      })?.code,
    ).toBe('invalid_env_allowlist')

    const el = await mountNode(<Tier0CliManifestSection />)
    // Initial seeded manifest from DemoP1cController
    expect(el.querySelector('[data-cli-manifest-card="aider-cli"]')).not.toBeNull()

    // Open Add dialog -> try invalid relative path -> rejected client-side (0 IPC)
    const commandSpy = vi.spyOn(useAppStore.getState().client, 'command')
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-tier0-add-btn]')!.click()
    })
    const dialog = document.querySelector('[data-slot="cli-manifest-dialog"]')!
    await act(async () => {
      setNativeInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-id]')!, 'goose-cli')
      setNativeInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-name]')!, 'Goose CLI')
      setNativeInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-bin-path]')!, 'relative/goose')
    })
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-tier0-save-btn]')!.click()
    })
    expect(dialog.querySelector('[data-slot="cli-manifest-form-error"]')).not.toBeNull()
    expect(commandSpy).not.toHaveBeenCalled()

    // Try shell metacharacter in bin_path -> rejected client-side
    await act(async () => {
      setNativeInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-bin-path]')!, '/opt/bin/goose|cat')
    })
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-tier0-save-btn]')!.click()
    })
    expect(dialog.querySelector('[data-slot="cli-manifest-form-error"]')).not.toBeNull()
    expect(commandSpy).not.toHaveBeenCalled()

    // Valid manifest -> saves cleanly and renders card
    await act(async () => {
      setNativeInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-bin-path]')!, '/opt/homebrew/bin/goose')
      setNativeInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-new-args]')!, 'session')
      setNativeInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-resume-args]')!, 'session --name {session_id}')
      setNativeInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-transcript-glob]')!, '.goose/sessions/*.jsonl')
    })
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-tier0-save-btn]')!.click()
    })
    expect(document.querySelector('[data-slot="cli-manifest-dialog"]')).toBeNull()
    const createdCard = el.querySelector('[data-cli-manifest-card="goose-cli"]')!
    expect(createdCard).not.toBeNull()
    expect(createdCard.textContent).toContain('/opt/homebrew/bin/goose')

    // Edit preserves existing fields (transcript_glob, env_allowlist) while updating display_name
    await act(async () => {
      createdCard.querySelector<HTMLButtonElement>('[data-edit-cli-manifest="goose-cli"]')!.click()
    })
    const editDialog = document.querySelector('[data-slot="cli-manifest-dialog"]')!
    expect(editDialog.querySelector<HTMLInputElement>('[data-tier0-input-id]')!.disabled).toBe(true)
    await act(async () => {
      setNativeInputValue(editDialog.querySelector<HTMLInputElement>('[data-tier0-input-name]')!, 'Goose Local CLI')
    })
    await act(async () => {
      editDialog.querySelector<HTMLButtonElement>('[data-tier0-save-btn]')!.click()
    })
    const edited = useAppStore.getState().cliAdapterManifests.find((m) => m.manifest_id === 'goose-cli')!
    expect(edited.display_name).toBe('Goose Local CLI')
    expect(edited.transcript_glob).toBe('.goose/sessions/*.jsonl')
    expect(edited.env_allowlist).toEqual(['LANG', 'LC_ALL'])

    // Toggle enabled -> disabled
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-toggle-cli-manifest="goose-cli"]')!.click()
    })
    expect(
      el.querySelector('[data-cli-manifest-card="goose-cli"]')?.getAttribute('data-cli-manifest-enabled'),
    ).toBe('false')

    // Delete: cancel first -> still present; confirm -> removed
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-delete-cli-manifest="goose-cli"]')!.click()
    })
    const delDialog = document.querySelector('[data-slot="delete-cli-manifest-dialog"]')!
    expect(delDialog).not.toBeNull()
    await act(async () => {
      delDialog.querySelector<HTMLButtonElement>('[data-tier0-delete-cancel]')!.click()
    })
    expect(el.querySelector('[data-cli-manifest-card="goose-cli"]')).not.toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-delete-cli-manifest="goose-cli"]')!.click()
    })
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-tier0-delete-confirm]')!.click()
    })
    expect(el.querySelector('[data-cli-manifest-card="goose-cli"]')).toBeNull()
  })

  it('ignores stale list_cli_adapter_manifests response after client swap', async () => {
    const oldClient = useAppStore.getState().client
    const staleWaiter: { resolve: ((v: CliAdapterManifest[]) => void) | null } = { resolve: null }
    vi.spyOn(oldClient, 'query').mockImplementation(async (req: QueryRequest) => {
      if (req.op === 'list_cli_adapter_manifests') {
        const list = await new Promise<CliAdapterManifest[]>((resolve) => {
          staleWaiter.resolve = resolve
        })
        return { op: 'cli_adapter_manifest_list', manifests: list }
      }
      throw new Error(`unexpected query ${req.op}`)
    })

    const staleReq = useAppStore.getState().refreshCliAdapterManifests()

    // Swap to a fresh client before stale response resolves
    const freshClient = new DemoTransport()
    await act(async () => {
      await useAppStore.getState().setClient(freshClient)
    })

    // Resolve stale response with poisoned entry -> MUST be dropped
    staleWaiter.resolve?.([
      {
        manifest_id: 'stale-poison',
        display_name: 'Stale Poison',
        bin_path: '/usr/bin/stale',
        new_args: [],
        resume_args: [],
        env_allowlist: ['LANG'],
        enabled: true,
        updated_at_ms: 1,
      },
    ])
    await staleReq

    expect(useAppStore.getState().cliAdapterManifests.some((m) => m.manifest_id === 'stale-poison')).toBe(false)
  })
})

// ---------------------------------------------------------------------------
// 6. disposeTransport / setResyncHandler resets & 7-locale CJK-leak audit
// ---------------------------------------------------------------------------
describe('P1-C lifecycle resets & 7-locale hygiene', () => {
  it('disposeTransport cleanly resets all enginesD61Slice state', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const bot = useAppStore.getState().bots[0]!

    await act(async () => {
      await useAppStore.getState().switchSessionToCliPty(sid, bot.bot_id)
      useAppStore.getState().recordConnectionRecoverySummary({
        trigger: 'system_wake',
        resumedFromLastSeq: false,
        previousEpoch: 1,
        daemonInstanceEpoch: 2,
        downtimeMs: 1200,
        wakeEpoch: 1,
        hadUnconfirmedWriteInFlight: true,
        unconfirmedWriteCount: 1,
        recoveredAtMs: Date.now(),
      })
    })
    expect(useAppStore.getState().cliLeaseBySession[sid]).not.toBeNull()
    expect(useAppStore.getState().connectionRecoverySummary).not.toBeNull()

    await act(async () => {
      await useAppStore.getState().disposeTransport()
    })

    const after = useAppStore.getState()
    expect(after.cliLeaseBySession).toEqual({})
    expect(after.cliLeasePhaseBySession).toEqual({})
    expect(after.cliLeaseBusyBySession).toEqual({})
    expect(after.claudeEpochRecommendationBySession).toEqual({})
    expect(after.cliAdapterManifests).toEqual([])
    expect(after.connectionRecoverySummary).toBeNull()
    expect(after.connectionSupervisorState).toEqual({ kind: 'connected', epoch: 0 })
  })

  it('has zero CJK leaks in non-CJK locales across all P1-C namespaces', () => {
    const CJK_RE = /[\u3040-\u30ff\u3400-\u9fff\uf900-\ufaff]/
    const nonCjkLocales = [
      ['en', enLocale],
      ['es', esLocale],
      ['fr', frLocale],
      ['pt', ptLocale],
    ] as const
    const namespaces = ['shell', 'engines', 'cliInterop', 'tier0Manifest'] as const

    const collectStrings = (obj: unknown, out: string[] = []): string[] => {
      if (typeof obj === 'string') out.push(obj)
      else if (obj && typeof obj === 'object') {
        for (const v of Object.values(obj)) collectStrings(v, out)
      }
      return out
    }

    for (const [loc, data] of nonCjkLocales) {
      for (const ns of namespaces) {
        const values = collectStrings((data as Record<string, unknown>)[ns])
        for (const v of values) {
          expect(CJK_RE.test(v), `CJK leak in ${loc}.${ns}: ${v}`).toBe(false)
        }
      }
    }

    // Verify CJK locales also have full tier0Manifest & cliInterop trees populated
    for (const locData of [jaLocale, zhCnLocale, zhTwLocale]) {
      expect(Object.keys((locData as Record<string, Record<string, unknown>>).tier0Manifest).length).toBeGreaterThan(20)
      expect(Object.keys((locData as Record<string, Record<string, unknown>>).cliInterop).length).toBeGreaterThan(10)
    }
  })
})
