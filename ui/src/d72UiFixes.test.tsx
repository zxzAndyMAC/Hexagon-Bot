// D72-UI-RELOAD-AND-PICKER Regression Suite (D72-1b / D72-3 / D72-4b)
// Covers:
// 1. D72-1b: turn_failed(unknown_side_effect_in_flight) auto-refreshes snapshot (with stale client/epoch guards)
//    so persisted outcome_unknown tool receipts hydrate immediately and clicking "Inspect" locates/expands the card.
// 2. D72-3: Multi-turn replay & stale inlineError suppression across turn_completed, selectSession(sinceSeq: null)
//    historical TurnFailed replay, and ChatView defense-in-depth render guard (preserving unknown_side_effect_in_flight).
// 3. D72-4b: RouteTargetCascader preserves non-default modelId (e.g. gemini-4-neon) when available_models is [] during
//    backend probing, while empty / 'default' modelId still falls back cleanly to activeModels[0] or 'default'.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  CanonicalSessionSnapshot,
  ErrorCode,
  QueryRequest,
  StreamTopic,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import { ChatView } from '@/components/views/ChatView'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'
import { ArtifactSandboxFrame } from '@/components/artifacts/ArtifactSandboxFrame'
import * as artifactCsp from '@/components/artifacts/artifactCsp'
import { TooltipProvider } from '@/components/ui/tooltip'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { TauriDesktopBridge } from '@/transport/tauriDesktopBridge'
import { TauriTransport, type TauriBridge } from '@/transport/tauriTransport'
import type { StreamHandlers, StreamSubscriptionHandle } from '@/transport/client'
import i18n from '@/i18n'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function mountNode(node: ReactNode) {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

async function flushMicrotasks(ticks = 6) {
  await act(async () => {
    for (let i = 0; i < ticks; i += 1) {
      await Promise.resolve()
    }
  })
}

function makeUserEntry(sessionId: string, seq: number, text: string): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: Date.now() - (100 - seq) * 1000,
    kind: {
      kind: 'user_message',
      text,
      attachments: [],
      mentions: [],
    },
  }
}

function makeAssistantEntry(
  sessionId: string,
  seq: number,
  turnId: string,
  text: string,
  toolReceipts: Extract<TimelineEntry['kind'], { kind: 'assistant_message' }>['tool_receipts'] = [],
): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: Date.now() - (100 - seq) * 1000,
    kind: {
      kind: 'assistant_message',
      bot_id: 'bot-architect',
      turn_id: turnId,
      attempt_epoch: 1,
      backend_id: 'agy',
      model_id: 'gemini-4-neon',
      text,
      reasoning_summary: null,
      tool_receipts: toolReceipts,
    },
  }
}

function makeSystemNotice(
  sessionId: string,
  seq: number,
  code: ErrorCode,
  message: string,
): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: Date.now() - (100 - seq) * 1000,
    kind: {
      kind: 'system_notice',
      severity: 'alert',
      code,
      message,
    },
  }
}

function makeAgyBackend(overrides: Partial<AgentBackendStatus> = {}): AgentBackendStatus {
  const baseOrthogonal = {
    installation: { kind: 'available' as const, version: '1.0.0' },
    auth: 'authenticated' as const,
    protocol: { kind: 'compatible' as const },
    driver_version: '1.0.0',
    privilege_boundary: 'workspace_sandbox' as const,
    inspected_at_ms: Date.now(),
  }
  return {
    backend_id: 'agy',
    display_name: 'Antigravity',
    kind: 'acp',
    brand_key: 'google',
    available_models: [],
    model_descriptors: [],
    dispatch_readiness: 'ready_direct',
    ui_status: { primary: 'ready', sub_badges: [], cooling_down_until_ms: null },
    orthogonal: baseOrthogonal,
    capabilities: {
      streaming: true,
      tool_calling: true,
      vision: true,
      max_context_tokens: 1_000_000,
      supports_reasoning_effort: true,
    },
    ...overrides,
  } as AgentBackendStatus
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  demo = new DemoTransport()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = null
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  vi.restoreAllMocks()
})

describe('D72-1b: turn_failed(unknown_side_effect_in_flight) auto-refreshes snapshot with client/epoch guards', () => {
  it('auto-hydrates persisted outcome_unknown tool receipt on turn_failed so clicking Inspect highlights and expands the card', async () => {
    const sid = 'sess-demo-repo'
    await act(async () => {
      await useAppStore.getState().selectSession(sid)
    })

    const baseSnap = useAppStore.getState().snapshots[sid]!
    const turnId = 'turn-d72-unknown-1'
    const callId = 'call-d72-unknown-write-1'

    const preFailSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 1,
      entries: [makeUserEntry(sid, 1, 'Edit index.html and start preview')],
      summary: { ...baseSnap.summary, is_running: true },
    }

    const hydratedSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 3,
      entries: [
        makeUserEntry(sid, 1, 'Edit index.html and start preview'),
        makeAssistantEntry(sid, 2, turnId, 'Write command interrupted before completion.', [
          {
            call_id: callId,
            tool_name: 'native_write',
            tier: 'write_or_command_card',
            status: 'outcome_unknown',
            summary: 'Write to index.html (outcome unconfirmed)',
            affected_target: 'index.html',
          },
        ]),
        makeSystemNotice(
          sid,
          3,
          'unknown_side_effect_in_flight',
          'Turn paused because a write side effect could not be confirmed.',
        ),
      ],
      summary: { ...baseSnap.summary, is_running: false },
    }

    await act(async () => {
      useAppStore.setState((s) => ({
        toasts: [],
        snapshots: { ...s.snapshots, [sid]: preFailSnap },
      }))
    })

    const origQuery = demo.query.bind(demo)
    const loadSessionSpy = vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'load_session' && req.session_id === sid) {
        return Promise.resolve({ op: 'session_loaded', snapshot: hydratedSnap })
      }
      if (req.op === 'list_recovery_checkpoints') {
        return Promise.resolve({
          op: 'recovery_checkpoint_list',
          queue: {
            auto_resume_safe_count: 0,
            human_review_required_count: 1,
            halted_count: 0,
            entries: [
              {
                command_id: 'cmd-d72-unknown-1',
                action_id: 'act-d72-unknown-1',
                session_id: sid,
                turn_id: turnId,
                attempt_count: 1,
                max_recovery_attempts: 3,
                status: 'review',
                disposition: { kind: 'outcome_unknown_review', reasons: ['unknown_external_write'] },
                has_unknown_external_write: true,
                has_pending_human_approval: false,
                idempotent_safe: false,
                summary: 'External write requires reconciliation',
              },
            ],
          },
        })
      }
      return origQuery(req)
    })

    const el = await mountNode(<ChatView />)

    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: turnId,
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        seq: 10,
        timestamp_ms: Date.now(),
      })
    })

    // Emit turn_failed(unknown_side_effect_in_flight): must auto-refresh snapshot & hydrate outcome_unknown card
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed',
        session_id: sid,
        turn_id: turnId,
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 11,
        failure: 'unknown_side_effect_in_flight',
        error: {
          code: 'unknown_side_effect_in_flight',
          message: 'A file write may have completed before the connection dropped.',
          retryable: false,
          recovery_action: {
            kind: 'inspect_unknown_side_effect',
            session_id: sid,
            turn_id: turnId,
          },
        },
        per_slot_reasons: [],
      })
    })
    await flushMicrotasks()

    expect(
      loadSessionSpy.mock.calls.some(
        ([req]) => req.op === 'load_session' && req.session_id === sid,
      ),
    ).toBe(true)
    expect(useAppStore.getState().liveTurns[sid]).toBeUndefined()
    expect(useAppStore.getState().sessionErrors[sid]?.error.code).toBe(
      'unknown_side_effect_in_flight',
    )

    const errCard = el.querySelector<HTMLElement>('[data-slot="session-inline-error"]')!
    expect(errCard).not.toBeNull()
    const unknownCard = el.querySelector<HTMLElement>(`[data-tool-call-id="${callId}"]`)!
    expect(unknownCard).not.toBeNull()
    expect(unknownCard.getAttribute('data-tool-expanded')).toBe('false')

    const scrollSpy = vi.fn()
    unknownCard.scrollIntoView = scrollSpy
    const inspectBtn = errCard.querySelector<HTMLButtonElement>('[data-inspect-unknown-btn]')!
    expect(inspectBtn).not.toBeNull()
    await act(async () => {
      inspectBtn.click()
    })

    expect(scrollSpy).toHaveBeenCalled()
    expect(unknownCard.getAttribute('data-tool-expanded')).toBe('true')
    expect(unknownCard.getAttribute('data-tool-highlighted')).toBe('true')
    expect(useAppStore.getState().toasts).toHaveLength(0)
  })

  it('guards turn_failed snapshot refresh against disposeTransport and setClient swaps without unhandled rejections', async () => {
    const sid = 'sess-demo-repo'
    await act(async () => {
      await useAppStore.getState().selectSession(sid)
    })

    const baseSnap = useAppStore.getState().snapshots[sid]!
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          [sid]: {
            ...baseSnap,
            head_seq: 1,
            entries: [makeUserEntry(sid, 1, 'Run write command')],
          },
        },
      }))
    })

    const querySpy = vi.spyOn(demo, 'query')

    // Case A: disposeTransport bumps transportSessionEpoch before microtask fires -> refresh does not fire
    useAppStore.getState().applyStreamDelta({
      kind: 'turn_failed',
      session_id: sid,
      turn_id: 'turn-disposed-epoch',
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      seq: 20,
      failure: 'unknown_side_effect_in_flight',
      error: {
        code: 'unknown_side_effect_in_flight',
        message: 'Interrupted write',
        retryable: false,
        recovery_action: {
          kind: 'inspect_unknown_side_effect',
          session_id: sid,
          turn_id: 'turn-disposed-epoch',
        },
      },
      per_slot_reasons: [],
    })
    await act(async () => {
      await useAppStore.getState().disposeTransport()
    })
    await flushMicrotasks()
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'load_session')).toHaveLength(0)

    // Case B: setClient swaps transport before microtask fires -> old client refresh never fires
    const client1 = new DemoTransport()
    const client2 = new DemoTransport()
    await act(async () => {
      await useAppStore.getState().setClient(client1)
      await useAppStore.getState().bootstrap()
      await useAppStore.getState().selectSession(sid)
      const s1 = useAppStore.getState().snapshots[sid]!
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          [sid]: { ...s1, head_seq: 1, entries: [makeUserEntry(sid, 1, 'Pending write')] },
        },
      }))
    })
    const client1QuerySpy = vi.spyOn(client1, 'query')
    const client2QuerySpy = vi.spyOn(client2, 'query')

    useAppStore.getState().applyStreamDelta({
      kind: 'turn_failed',
      session_id: sid,
      turn_id: 'turn-client-swap',
      bot_id: 'bot-architect',
      attempt_epoch: 1,
      seq: 21,
      failure: 'chain_exhausted',
      error: {
        code: 'backend_unavailable',
        message: 'Disconnected',
        retryable: true,
        recovery_action: { kind: 'retry' },
      },
      per_slot_reasons: [],
    })
    await act(async () => {
      await useAppStore.getState().setClient(client2)
    })
    await flushMicrotasks()

    expect(client1QuerySpy.mock.calls.filter(([r]) => r.op === 'load_session')).toHaveLength(0)
    expect(client2QuerySpy.mock.calls.filter(([r]) => r.op === 'load_session')).toHaveLength(0)
  })
})

describe('D72-3: Multi-turn wire_log replay & stale inlineError suppression', () => {
  it('clears sessionErrors on turn_completed and selectSession, ignores replayed historical turn_failed, and enforces ChatView defense-in-depth', async () => {
    const sidA = 'sess-demo-repo'
    const otherSess = useAppStore
      .getState()
      .sessions.find((s) => s.session_id !== sidA)!
    const sidB = otherSess.session_id

    await act(async () => {
      await useAppStore.getState().selectSession(sidA)
    })

    const baseSnap = useAppStore.getState().snapshots[sidA]!

    // 1. Turn 1 fails -> sessionErrors[sidA] is populated
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          [sidA]: {
            ...baseSnap,
            head_seq: 1,
            entries: [makeUserEntry(sidA, 1, 'Turn 1 prompt')],
          },
        },
      }))
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sidA,
        turn_id: 'turn-1',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        seq: 1,
        timestamp_ms: Date.now(),
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed',
        session_id: sidA,
        turn_id: 'turn-1',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 2,
        failure: 'chain_exhausted',
        error: {
          code: 'backend_unavailable',
          message: 'Turn 1 transient outage',
          retryable: true,
          recovery_action: { kind: 'retry' },
        },
        per_slot_reasons: [],
      })
    })
    await flushMicrotasks()
    expect(useAppStore.getState().sessionErrors[sidA]?.turn_id).toBe('turn-1')

    // 2. Turn 2 succeeds -> turn_completed explicitly clears sessionErrors[sidA]
    const multiTurnSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 6,
      entries: [
        makeUserEntry(sidA, 1, 'Turn 1 prompt'),
        makeSystemNotice(sidA, 2, 'backend_unavailable', 'Turn 1 transient outage'),
        makeUserEntry(sidA, 3, 'Turn 2 prompt'),
        makeAssistantEntry(sidA, 4, 'turn-2', 'Turn 2 succeeded cleanly.'),
        makeUserEntry(sidA, 5, 'Turn 3 prompt'),
        makeAssistantEntry(sidA, 6, 'turn-3', 'Turn 3 also succeeded cleanly.'),
      ],
      summary: { ...baseSnap.summary, is_running: false },
    }
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'load_session' && req.session_id === sidA) {
        return Promise.resolve({ op: 'session_loaded', snapshot: multiTurnSnap })
      }
      return origQuery(req)
    })

    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sidA,
        turn_id: 'turn-2',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        seq: 3,
        timestamp_ms: Date.now(),
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sidA,
        turn_id: 'turn-2',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 4,
        committed_seq: 4,
        active_generation_ms: 210,
        output_tokens: 18,
        live_tok_per_sec: 42,
      })
    })
    await flushMicrotasks()
    expect(useAppStore.getState().sessionErrors[sidA]).toBeUndefined()

    // 3. Switch away to sidB, plant a stale sessionErrors[sidA], then selectSession(sidA) with
    //    wire_log replay from sinceSeq: null emitting historical TurnFailed(turn-1)
    const origSubscribe = demo.subscribe.bind(demo)
    let replaySubHandlers: StreamHandlers | null = null
    vi.spyOn(demo, 'subscribe').mockImplementation(
      async (topic: StreamTopic, handlers: StreamHandlers, opts) => {
        if (topic.kind === 'session_timeline' && topic.session_id === sidA) {
          replaySubHandlers = handlers
          const handle: StreamSubscriptionHandle = {
            subscriptionId: 'sub-d72-replay',
            topic,
            getCurrentSubscriptionId: () => 'sub-d72-replay',
            getLastSeq: () => 2,
            unsubscribe: async () => {},
          }
          // Replay historical TurnFailed(turn-1) from wire_log (sinceSeq: null)
          handlers.onEvent(
            {
              channel: 'session_delta',
              delta: {
                kind: 'turn_failed',
                session_id: sidA,
                turn_id: 'turn-1',
                bot_id: 'bot-architect',
                attempt_epoch: 1,
                seq: 2,
                failure: 'chain_exhausted',
                error: {
                  code: 'backend_unavailable',
                  message: 'Turn 1 transient outage',
                  retryable: true,
                  recovery_action: { kind: 'retry' },
                },
                per_slot_reasons: [],
              },
            },
            2,
          )
          return handle
        }
        return origSubscribe(topic, handlers, opts)
      },
    )

    await act(async () => {
      await useAppStore.getState().selectSession(sidB)
      useAppStore.setState((s) => ({
        sessionErrors: {
          ...s.sessionErrors,
          [sidA]: {
            session_id: sidA,
            turn_id: 'turn-1',
            error: {
              code: 'backend_unavailable',
              message: 'Stale error before reload',
              retryable: true,
              recovery_action: { kind: 'retry' },
            },
          },
        },
      }))
    })

    const loadCallsBeforeSelect = (demo.query as ReturnType<typeof vi.fn>).mock.calls.filter(
      ([r]) => r.op === 'load_session' && r.session_id === sidA,
    ).length

    await act(async () => {
      await useAppStore.getState().selectSession(sidA)
    })
    await flushMicrotasks()

    expect(replaySubHandlers).not.toBeNull()
    expect(useAppStore.getState().sessionErrors[sidA]).toBeUndefined()
    // Exactly 1 load_session from selectSession itself (0 redundant refreshes from ignored historical turn_failed)
    const loadCallsAfterSelect = (demo.query as ReturnType<typeof vi.fn>).mock.calls.filter(
      ([r]) => r.op === 'load_session' && r.session_id === sidA,
    ).length
    expect(loadCallsAfterSelect - loadCallsBeforeSelect).toBe(1)

    const el = await mountNode(<ChatView />)
    expect(el.querySelector('[data-slot="session-inline-error"]')).toBeNull()
    expect(el.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()

    // 4. ChatView defense-in-depth: stale turn_id inlineError is hidden when !hasUnansweredLastUser
    await act(async () => {
      useAppStore.setState((s) => ({
        sessionErrors: {
          ...s.sessionErrors,
          [sidA]: {
            session_id: sidA,
            turn_id: 'turn-1',
            error: {
              code: 'backend_unavailable',
              message: 'Injected stale turn error',
              retryable: true,
              recovery_action: { kind: 'retry' },
            },
          },
        },
      }))
    })
    expect(el.querySelector('[data-slot="session-inline-error"]')).toBeNull()
    expect(el.querySelector('[data-slot="retry-last-turn-bar"]')).toBeNull()

    // 5. ChatView defense-in-depth still renders unknown_side_effect_in_flight even when !hasUnansweredLastUser
    await act(async () => {
      useAppStore.setState((s) => ({
        recoveryQueue: null,
        sessionErrors: {
          ...s.sessionErrors,
          [sidA]: {
            session_id: sidA,
            turn_id: 'turn-3',
            error: {
              code: 'unknown_side_effect_in_flight',
              message: 'Unconfirmed write side effect',
              retryable: false,
              recovery_action: {
                kind: 'inspect_unknown_side_effect',
                session_id: sidA,
                turn_id: 'turn-3',
              },
            },
          },
        },
      }))
    })
    expect(el.querySelector('[data-slot="session-inline-error"]')).not.toBeNull()
  })
})

describe('D72-4b: RouteTargetCascader preserves selected modelId during empty catalog probe', () => {
  it('displays preserved gemini-4-neon instead of default when available_models is [] during probing', async () => {
    const agyProbing = makeAgyBackend({
      available_models: [],
      model_descriptors: [],
    })

    const el = await mountNode(
      <RouteTargetCascader
        backends={[agyProbing]}
        backendId="agy"
        modelId="gemini-4-neon"
        effort={null}
        onChange={vi.fn()}
        variant="capsule"
      />,
    )

    const modelLabel = el.querySelector<HTMLElement>('[data-cascader-trigger-model]')!
    expect(modelLabel).not.toBeNull()
    expect(modelLabel.textContent).toBe('gemini-4-neon')
    const trigger = el.querySelector<HTMLButtonElement>('[data-route-cascader-trigger]')!
    expect(trigger.title).toContain('gemini-4-neon')
    expect(trigger.title).not.toContain('default')

    // Empty or 'default' modelId still falls back cleanly to activeModels[0] or 'default'
    const agyLoaded = makeAgyBackend({
      available_models: ['gemini-4-pro', 'gemini-4-neon'],
      model_descriptors: [
        { id: 'gemini-4-pro', display_name: 'Gemini 4 Pro' },
        { id: 'gemini-4-neon', display_name: 'Gemini 4 Neon' },
      ],
    })

    const elDefaultWithCatalog = await mountNode(
      <RouteTargetCascader
        backends={[agyLoaded]}
        backendId="agy"
        modelId="default"
        effort={null}
        onChange={vi.fn()}
        variant="capsule"
      />,
    )
    expect(
      elDefaultWithCatalog.querySelector<HTMLElement>('[data-cascader-trigger-model]')?.textContent,
    ).toBe('Gemini 4 Pro')

    const elEmptyWithEmptyCatalog = await mountNode(
      <RouteTargetCascader
        backends={[agyProbing]}
        backendId="agy"
        modelId=""
        effort={null}
        onChange={vi.fn()}
        variant="capsule"
      />,
    )
    expect(
      elEmptyWithEmptyCatalog.querySelector<HTMLElement>('[data-cascader-trigger-model]')
        ?.textContent,
    ).toBe('default')
  })
})

describe('D72 Addendum 1: Artifact HTML sandbox zero-padding, zero-ResizeObserver & flex-1 full-pane fit', () => {
  it('builds 100vh pelican HTML without padding:12px or ResizeObserver while preserving CSP, theme_sync, link_click, and hexagonExport', () => {
    const pelicanHtml =
      '<!doctype html><meta charset="utf-8"><style>body{margin:0;background:#8de0fa}svg{display:block;width:100%;height:100vh}</style><svg viewBox="0 0 600 360"></svg>'
    const built = artifactCsp.buildSandboxedHtmlDocument(pelicanHtml, 'tok-pelican', {
      mode: 'light',
      tokens: { '--surface': 'oklch(100% 0 0)' },
    })

    expect(built).toContain(`content="${artifactCsp.ARTIFACT_SANDBOX_CSP}"`)
    expect(built).toContain('html{height:100%;margin:0;padding:0;box-sizing:border-box;}')
    expect(built).toContain('body{margin:0;padding:0;min-height:100%;')
    expect(built).not.toContain('padding:12px')
    expect(built).not.toContain('ResizeObserver')
    expect(built).not.toContain('reportHeight')
    expect(built).toContain("type!=='theme_sync'")
    expect(built).toContain("type:'link_click'")
    expect(built).toContain('window.hexagonExport=function')
  })

  it('mounts ArtifactSandboxFrame with flex-1 min-h-0 before resize, drops flex-1 on explicit trusted resize, and resets on revision switch', async () => {
    const tokenSpy = vi
      .spyOn(artifactCsp, 'generateChannelToken')
      .mockReturnValueOnce('tok-art-r1')
      .mockReturnValueOnce('tok-art-r2')

    const origCreateObjectURL = URL.createObjectURL
    const origRevokeObjectURL = URL.revokeObjectURL
    let urlSeq = 0
    URL.createObjectURL = vi.fn(() => `blob:https://hexagon.local/d72-art-${++urlSeq}`)
    URL.revokeObjectURL = vi.fn()

    try {
      const el = await mountNode(
        <ArtifactSandboxFrame
          content="<svg style='width:100%;height:100vh'></svg>"
          revision={1}
          title="pelican.html"
          viewportMode="desktop"
          isResizing={false}
          onFallback={vi.fn()}
          onExportRequest={vi.fn()}
        />,
      )
      await flushMicrotasks()

      const iframe = el.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
      expect(iframe).not.toBeNull()
      const cardWrapper = iframe.parentElement!
      expect(cardWrapper.className).toContain('flex')
      expect(cardWrapper.className).toContain('flex-col')
      expect(cardWrapper.className).toContain('h-full')
      expect(cardWrapper.className).not.toContain('h-fit')
      expect(iframe.className).toContain('flex-1')
      expect(iframe.className).toContain('min-h-0')
      expect(iframe.style.height).toBe('420px')

      const fakeWin = { postMessage: vi.fn() } as unknown as Window
      Object.defineProperty(iframe, 'contentWindow', { value: fakeWin, configurable: true })

      // Trusted explicit resize message transitions out of flex-1 full-pane mode into h-fit explicit height
      await act(async () => {
        window.dispatchEvent(
          new MessageEvent('message', {
            source: fakeWin,
            origin: 'null',
            data: { channel: 'tok-art-r1', type: 'resize', height: 640 },
          }),
        )
      })
      expect(iframe.style.height).toBe('640px')
      expect(iframe.className).not.toContain('flex-1')
      expect(cardWrapper.className).toContain('h-fit')
      expect(cardWrapper.className).toContain('shrink-0')
      expect(cardWrapper.className).not.toContain('h-full')

      // Switching revision resets back to flex-1 full-pane fit and default 420px style height
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <ArtifactSandboxFrame
              content="<svg style='width:100%;height:100vh'><circle r='10'/></svg>"
              revision={2}
              title="pelican.html"
              viewportMode="desktop"
              isResizing={false}
              onFallback={vi.fn()}
              onExportRequest={vi.fn()}
            />
          </TooltipProvider>,
        )
      })
      await flushMicrotasks()

      const iframeR2 = el.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
      expect(iframeR2).not.toBeNull()
      expect(iframeR2.style.height).toBe('420px')
      expect(iframeR2.className).toContain('flex-1')
      expect(iframeR2.className).toContain('min-h-0')
      expect(iframeR2.parentElement!.className).toContain('h-full')
      expect(iframeR2.parentElement!.className).not.toContain('h-fit')
    } finally {
      tokenSpy.mockRestore()
      URL.createObjectURL = origCreateObjectURL
      URL.revokeObjectURL = origRevokeObjectURL
    }
  })
})

describe('D72 Addendum 2: Forward-compatible export saved file_name parsing & toast', () => {
  it('normalizes optional file_name to basename only in TauriDesktopBridge and omits it when absent or null', async () => {
    let nextInvokeRes: unknown = { saved: true, byte_len: 1776, file_name: 'exported-pelican.html' }
    const bridge: TauriBridge = {
      invoke: async <T,>() => nextInvokeRes as T,
      listen: async () => () => {},
    }
    const desktop = new TauriDesktopBridge(async () => bridge)

    const r1 = await desktop.exportArtifact({
      kind: 'html',
      filenameSuggested: 'preview.html',
      content: '<html></html>',
    })
    expect(r1).toEqual({ saved: true, byte_len: 1776, file_name: 'exported-pelican.html' })

    // Strips POSIX & Windows path prefixes down to basename only
    nextInvokeRes = {
      saved: true,
      byte_len: 1776,
      file_name: '/private/tmp/hx-v377-cua-evidence/exported-pelican.html',
    }
    const r2 = await desktop.exportArtifact({
      kind: 'html',
      filenameSuggested: 'preview.html',
      content: '<html></html>',
    })
    expect(r2).toEqual({ saved: true, byte_len: 1776, file_name: 'exported-pelican.html' })

    nextInvokeRes = {
      saved: true,
      byte_len: 1776,
      file_name: 'C:\\Users\\demo\\Downloads\\exported-pelican.html',
    }
    const r3 = await desktop.exportArtifact({
      kind: 'html',
      filenameSuggested: 'preview.html',
      content: '<html></html>',
    })
    expect(r3).toEqual({ saved: true, byte_len: 1776, file_name: 'exported-pelican.html' })

    // Omits file_name completely when absent or null (100% compatible with strict toEqual assertions)
    nextInvokeRes = { saved: true, byte_len: 120 }
    const r4 = await desktop.exportArtifact({
      kind: 'html',
      filenameSuggested: 'preview.html',
      content: '<html></html>',
    })
    expect(r4).toEqual({ saved: true, byte_len: 120 })
    expect('file_name' in r4).toBe(false)

    nextInvokeRes = { saved: true, byte_len: 120, file_name: null }
    const r5 = await desktop.exportArtifact({
      kind: 'html',
      filenameSuggested: 'preview.html',
      content: '<html></html>',
    })
    expect(r5).toEqual({ saved: true, byte_len: 120 })
    expect('file_name' in r5).toBe(false)
  })

  it('uses res.file_name in exportArtifactFile success toast and falls back to filenameSuggested when absent', async () => {
    let invokeRes: unknown = { saved: true, byte_len: 1776, file_name: 'exported-pelican.html' }
    const bridge: TauriBridge = {
      invoke: async <T,>(cmd: string) => {
        if (cmd === 'hex_export_artifact') return invokeRes as T
        return undefined as T
      },
      listen: async () => () => {},
    }
    const tauriTransport = new TauriTransport(bridge)
    await act(async () => {
      await useAppStore.getState().setClient(tauriTransport)
    })

    const ok1 = await useAppStore.getState().exportArtifactFile({
      kind: 'html',
      filenameSuggested: 'index.html',
      content: '<svg></svg>',
    })
    expect(ok1).toBe(true)
    expect(useAppStore.getState().toasts.at(-1)?.text).toContain('exported-pelican.html')

    // Fallback to filenameSuggested when backend omits file_name
    invokeRes = { saved: true, byte_len: 1776 }
    await act(async () => {
      useAppStore.setState({ toasts: [] })
    })
    const ok2 = await useAppStore.getState().exportArtifactFile({
      kind: 'html',
      filenameSuggested: 'fallback-pelican.html',
      content: '<svg></svg>',
    })
    expect(ok2).toBe(true)
    expect(useAppStore.getState().toasts.at(-1)?.text).toContain('fallback-pelican.html')
  })
})

describe('D72 Addendum 3: engines:probe-complete toast anti-zombie guard', () => {
  it('prevents toast resurrection after manual dismiss or TTL expiry while preserving in-place updates when still visible', async () => {
    vi.useFakeTimers()
    try {
      vi.setSystemTime(new Date('2026-12-23T12:00:00.000Z'))

      const probeDemo = new DemoTransport()
      const origSubscribe = probeDemo.subscribe.bind(probeDemo)
      let backendHandlers: StreamHandlers | null = null
      vi.spyOn(probeDemo, 'subscribe').mockImplementation(async (topic, handlers, opts) => {
        if (topic.kind === 'backend_status') {
          backendHandlers = handlers
          return {
            subscriptionId: 'sub-d72-backend-status',
            topic,
            getCurrentSubscriptionId: () => 'sub-d72-backend-status',
            getLastSeq: () => 1,
            unsubscribe: async () => {},
          }
        }
        return origSubscribe(topic, handlers, opts)
      })

      const baseAgy = makeAgyBackend()
      const agyProbing = makeAgyBackend({
        ui_status: { primary: 'unauthenticated', sub_badges: ['auth_unknown'], cooling_down_until_ms: null },
        dispatch_readiness: 'needs_login',
        orthogonal: {
          ...baseAgy.orthogonal,
          auth: 'unknown',
        },
      })
      const agyReady = makeAgyBackend({
        available_models: ['gemini-4-neon'],
        ui_status: { primary: 'ready', sub_badges: [], cooling_down_until_ms: null },
        dispatch_readiness: 'ready_direct',
        orthogonal: {
          ...baseAgy.orthogonal,
          auth: 'authenticated',
        },
      })

      const origCmd = probeDemo.command.bind(probeDemo)
      vi.spyOn(probeDemo, 'command').mockImplementation(async (req) => {
        if (req.op === 'probe_all_backends') {
          return { op: 'backends_probed', backends: [agyProbing], probed_at_ms: Date.now() }
        }
        return origCmd(req)
      })

      await act(async () => {
        await useAppStore.getState().setClient(probeDemo)
        await useAppStore.getState().bootstrap()
      })
      expect(backendHandlers).not.toBeNull()

      // (a) Manual dismissToast before t=15s followed by backend_updated MUST NOT resurrect toast
      await act(async () => {
        await useAppStore.getState().probeAllBackends({ notify: true })
      })
      const toastA = useAppStore
        .getState()
        .toasts.find((t) => t.replaceKey === 'engines:probe-complete')!
      expect(toastA).toBeDefined()
      await act(async () => {
        useAppStore.getState().dismissToast(toastA.id)
      })
      expect(
        useAppStore.getState().toasts.some((t) => t.replaceKey === 'engines:probe-complete'),
      ).toBe(false)

      vi.advanceTimersByTime(3000)
      await act(async () => {
        backendHandlers!.onEvent({ channel: 'backend_updated', backend: agyReady }, 2)
      })
      expect(
        useAppStore.getState().toasts.some((t) => t.replaceKey === 'engines:probe-complete'),
      ).toBe(false)

      // (b) Natural TTL auto-dismiss followed by backend_updated at t=12s (inside 15s window) MUST NOT resurrect toast
      await act(async () => {
        await useAppStore.getState().probeAllBackends({ notify: true })
      })
      expect(
        useAppStore.getState().toasts.some((t) => t.replaceKey === 'engines:probe-complete'),
      ).toBe(true)

      await act(async () => {
        vi.advanceTimersByTime(8000)
      })
      expect(
        useAppStore.getState().toasts.some((t) => t.replaceKey === 'engines:probe-complete'),
      ).toBe(false)

      await act(async () => {
        vi.advanceTimersByTime(4000) // t = 12s < 15s
        backendHandlers!.onEvent({ channel: 'backend_updated', backend: agyReady }, 3)
      })
      expect(
        useAppStore.getState().toasts.some((t) => t.replaceKey === 'engines:probe-complete'),
      ).toBe(false)

      // (c) While toast IS still visible inside the 15s window, backend_updated STILL updates it in place
      await act(async () => {
        await useAppStore.getState().probeAllBackends({ notify: true })
      })
      const toastBefore = useAppStore
        .getState()
        .toasts.find((t) => t.replaceKey === 'engines:probe-complete')!
      expect(toastBefore).toBeDefined()
      expect(toastBefore.tone).toBe('info')

      await act(async () => {
        vi.advanceTimersByTime(1000)
        backendHandlers!.onEvent({ channel: 'backend_updated', backend: agyReady }, 4)
      })
      const toastAfter = useAppStore
        .getState()
        .toasts.find((t) => t.replaceKey === 'engines:probe-complete')!
      expect(toastAfter).toBeDefined()
      expect(toastAfter.tone).toBe('ok')
      expect(
        useAppStore.getState().toasts.filter((t) => t.replaceKey === 'engines:probe-complete'),
      ).toHaveLength(1)
    } finally {
      vi.useRealTimers()
    }
  })
})
