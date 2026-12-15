// W33A-UI Full-Flow Vitest Regression Suite (<= 600L, 0 React act() warnings):
// 1. Honest 4-state steer_capability UI & real SteerTurn vs CancelAndRequeue vs Unsupported + Interrupt
// 2. SteerDisposition authoritative routing (injected / queued_after_active / unknown with 0 auto-resend)
// 3. Single-hunk CAS revert (success refresh + SHA-256 mismatch Conflict toast & auto GetTurnDiff refresh)
// 4. Line-level @diff-comment (inline form, Escape isolation, 1024B UTF-8 & 16-item caps, composer chips, send & failure restore)
// 5. setClient full W33A transient cleanup
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { MAX_DIFF_ANNOTATION_COMMENT_BYTES, MAX_DIFF_ANNOTATIONS_PER_MESSAGE, type CommandResponse, type QueryResponse } from '@hexagon/protocol-ts'
import { ChatComposer } from '@/components/chat/ChatComposer'
import { DiffWorkbenchPane } from '@/components/views/DiffWorkbenchPane'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException } from '@/transport/client'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let demo: DemoTransport

async function flush() {
  await act(async () => { await new Promise((r) => setTimeout(r, 20)) })
}

function setTextValue(el: HTMLTextAreaElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
  el.dispatchEvent(new Event('change', { bubbles: true }))
}

async function setupDemo() {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  return useAppStore.getState().activeSessionId!
}

function ComposerHarness({ sessionId }: { sessionId: string }) {
  const liveTurn = useAppStore((s) => s.liveTurns[sessionId] ?? null)
  const backends = useAppStore((s) => s.backends)
  const sendMessage = useAppStore((s) => s.sendMessage)
  const activeBackend = backends.find((b) => b.backend_id === (liveTurn?.backend_id ?? 'claude-code')) ?? null
  return (
    <TooltipProvider delayDuration={0}>
      <ChatComposer
        sessionId={sessionId} mac={false} isTauriMode={false} liveTurnActive={Boolean(liveTurn)}
        workspace={{ kind: 'unbound' }} observedWorkspacePaths={[]} activeGroup={null} activeGroupMembers={[]}
        activeBackend={activeBackend} activeModel="claude-sonnet-4-5" backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}} onPopoverCloseAutoFocus={() => {}} textareaRef={{ current: null }}
        onOpenFilePicker={() => {}} onSend={async (txt, mentions) => { await sendMessage(sessionId, txt, mentions) }}
        onBackendSelect={() => {}} onIngestCandidates={async () => {}}
      />
    </TooltipProvider>
  )
}

function startLiveTurn(sessionId: string, turnId: string, backendId: string, seq: number) {
  useAppStore.getState().applyStreamDelta({
    kind: 'turn_started', session_id: sessionId, turn_id: turnId, bot_id: 'bot-architect',
    attempt_epoch: 1, backend_id: backendId, model_id: 'test-model', seq, timestamp_ms: Date.now(),
  })
}

function completeLiveTurn(sessionId: string, turnId: string, seq: number) {
  useAppStore.getState().applyStreamDelta({
    kind: 'turn_completed', session_id: sessionId, turn_id: turnId, bot_id: 'bot-architect',
    attempt_epoch: 1, committed_seq: seq, active_generation_ms: 100, output_tokens: 10, live_tok_per_sec: 10, seq,
  })
}

async function renderNode(node: React.ReactNode) {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => { root!.render(node) })
  return host
}

beforeEach(() => { localStorage.clear() })
afterEach(async () => {
  if (root) { await act(async () => { root!.unmount() }); root = null }
  host?.remove()
  host = null
  await useAppStore.getState().disposeTransport()
})

describe('W33A-UI: Honest 4-State Live Steer & Dispositions', () => {
  it('renders honest 4-state steer controls, dispatches real steer_turn vs cancel_and_requeue, hides unsupported, and keeps Interrupt available', async () => {
    const sid = await setupDemo()
    const el = await renderNode(<ComposerHarness sessionId={sid} />)
    const cmdSpy = vi.spyOn(demo, 'command')

    // 1. active_tool_boundary (anthropic-api): live steer dispatches steer_turn without cancel_turn
    await act(async () => {
      startLiveTurn(sid, 'turn-w33a-1', 'anthropic-api', 100)
      useAppStore.getState().enqueueComposerMessage(sid, 'Focus on edge cases')
      useAppStore.getState().enqueueComposerMessage(sid, '/compact')
    })
    await flush()

    const q1 = useAppStore.getState().queuedMessagesBySession[sid]
    const liveBtn = el.querySelector<HTMLButtonElement>(`[data-queued-steer="${q1[0].id}"]`)!
    const slashBtn = el.querySelector<HTMLButtonElement>(`[data-queued-steer="${q1[1].id}"]`)!
    expect(liveBtn.dataset.steerAction).toBe('live_steer')
    expect(liveBtn.getAttribute('aria-disabled')).toBeNull()
    expect(slashBtn.getAttribute('aria-disabled')).toBe('true')
    expect(el.querySelector('[data-steer-interrupt-btn]')).not.toBeNull()

    await act(async () => { liveBtn.click() })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'steer_turn' && c.text === 'Focus on edge cases')).toBe(true)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'cancel_turn')).toBe(false)
    expect(useAppStore.getState().queuedMessagesBySession[sid].map((m) => m.id)).toEqual([q1[1].id])
    expect(el.querySelector('[data-steer-outcome="injected"]')).not.toBeNull()

    // Direct slash steer attempt rejected client-side without wire call
    cmdSpy.mockClear()
    await act(async () => {
      expect(await useAppStore.getState().steerActiveTurn(sid, 'turn-w33a-1', '/handoff')).toBeNull()
    })
    expect(cmdSpy).not.toHaveBeenCalled()

    // 2. overlapping_prompt (codex-acp): live steer dispatches steer_turn without cancel_turn
    await act(async () => {
      useAppStore.getState().removeQueuedMessage(sid, q1[1].id)
      startLiveTurn(sid, 'turn-w33a-2', 'codex-acp', 110)
      useAppStore.getState().enqueueComposerMessage(sid, 'Keep tests deterministic')
    })
    await flush()
    const q2 = useAppStore.getState().queuedMessagesBySession[sid]
    const acpBtn = el.querySelector<HTMLButtonElement>(`[data-queued-steer="${q2[0].id}"]`)!
    expect(acpBtn.dataset.steerAction).toBe('live_steer')
    await act(async () => { acpBtn.click() })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'steer_turn' && c.turn_id === 'turn-w33a-2')).toBe(true)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'cancel_turn')).toBe(false)

    // 3. cancel_and_requeue (claude-code): honest Interrupt & Requeue dispatches cancel_turn + send_message
    cmdSpy.mockClear()
    await act(async () => {
      startLiveTurn(sid, 'turn-w33a-3', 'claude-code', 120)
      useAppStore.getState().enqueueComposerMessage(sid, 'Switch to sync mode')
    })
    await flush()
    const q3 = useAppStore.getState().queuedMessagesBySession[sid]
    const crBtn = el.querySelector<HTMLButtonElement>(`[data-queued-steer="${q3[0].id}"]`)!
    expect(crBtn.dataset.steerAction).toBe('cancel_and_requeue')
    expect(crBtn.textContent).toContain('Interrupt & Requeue')
    await act(async () => { crBtn.click() })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'cancel_turn')).toBe(true)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message' && c.text === 'Switch to sync mode')).toBe(true)

    // 4. unsupported (opencode-cli): 0 steer buttons, queue edit/delete & Interrupt still available
    cmdSpy.mockClear()
    await act(async () => {
      startLiveTurn(sid, 'turn-w33a-4', 'opencode-cli', 130)
      useAppStore.getState().enqueueComposerMessage(sid, 'Wait for completion')
    })
    await flush()
    expect(el.querySelectorAll('[data-queued-steer]').length).toBe(0)
    expect(el.querySelectorAll('[data-steer-action]').length).toBe(0)
    expect(el.querySelector('[data-queued-edit]')).not.toBeNull()
    expect(el.querySelector('[data-queued-delete]')).not.toBeNull()
    await act(async () => { el.querySelector<HTMLButtonElement>('[data-steer-interrupt-btn]')!.click() })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'cancel_turn' && c.turn_id === 'turn-w33a-4')).toBe(true)
  })

  it('handles queued_after_active without duplicating and removes unknown from auto-drain with 0 auto-resend', async () => {
    const sid = await setupDemo()
    const el = await renderNode(<ComposerHarness sessionId={sid} />)
    const cmdSpy = vi.spyOn(demo, 'command')

    // queued_after_active keeps item in queue for normal drain
    demo.w3.setNextSteerDisposition('queued_after_active')
    await act(async () => {
      startLiveTurn(sid, 'turn-disp-1', 'anthropic-api', 200)
      useAppStore.getState().enqueueComposerMessage(sid, 'Run after turn')
    })
    await flush()
    const q1 = useAppStore.getState().queuedMessagesBySession[sid]
    await act(async () => { el.querySelector<HTMLButtonElement>(`[data-queued-steer="${q1[0].id}"]`)!.click() })
    await flush()
    expect(useAppStore.getState().queuedMessagesBySession[sid]).toHaveLength(1)
    expect(el.querySelector('[data-steer-outcome="queued_after_active"]')).not.toBeNull()

    // unknown MUST remove item from queue, show honest warning bar, and NEVER auto-resend on turn_completed
    cmdSpy.mockClear()
    demo.w3.setNextSteerDisposition('unknown', 'ACP 1500ms grace timeout')
    await act(async () => { el.querySelector<HTMLButtonElement>(`[data-queued-steer="${q1[0].id}"]`)!.click() })
    await flush()
    expect(useAppStore.getState().queuedMessagesBySession[sid]).toHaveLength(0)
    const unknownBar = el.querySelector('[data-steer-outcome="unknown"]')
    expect(unknownBar?.getAttribute('role')).toBe('status')

    cmdSpy.mockClear()
    await act(async () => { completeLiveTurn(sid, 'turn-disp-1', 201) })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message')).toBe(false)
    expect(el.querySelector('[data-steer-outcome="unknown"]')).not.toBeNull()

    await act(async () => { el.querySelector<HTMLButtonElement>('[data-dismiss-steer-outcome]')!.click() })
    expect(el.querySelector('[data-steer-outcome]')).toBeNull()
    // Empty queue while streaming renders 0 redundant floating Interrupt buttons (bottom bar owns [data-stop-btn])
    await act(async () => { startLiveTurn(sid, 'turn-empty-q', 'anthropic-api', 205) })
    expect(el.querySelector('[data-steer-interrupt-btn]')).toBeNull()
  })

  it('prevents steer_turn vs turn_completed double-send on unknown and drains once on queued_after_active', async () => {
    const sid = await setupDemo()
    const el = await renderNode(<ComposerHarness sessionId={sid} />)
    const origCmd = demo.command.bind(demo)
    let resolveSteer!: (res: CommandResponse) => void
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation((req) => {
      if (req.op === 'steer_turn') {
        return new Promise<CommandResponse>((resolve) => { resolveSteer = resolve })
      }
      return origCmd(req)
    })

    // Case A: turn_completed fires while steer_turn is in flight -> blocked -> resolves `unknown` -> 0 send_message
    await act(async () => {
      startLiveTurn(sid, 'turn-race-1', 'anthropic-api', 210)
      useAppStore.getState().enqueueComposerMessage(sid, 'Race unknown item')
    })
    await flush()
    const qA = useAppStore.getState().queuedMessagesBySession[sid]
    let steerPromise!: Promise<unknown>
    await act(async () => {
      steerPromise = useAppStore.getState().steerActiveTurn(sid, 'turn-race-1', qA[0].text, { queueItemId: qA[0].id })
    })
    expect(el.querySelector<HTMLButtonElement>(`[data-queued-edit="${qA[0].id}"]`)!.disabled).toBe(true)
    expect(el.querySelector<HTMLButtonElement>(`[data-queued-delete="${qA[0].id}"]`)!.disabled).toBe(true)
    await act(async () => { completeLiveTurn(sid, 'turn-race-1', 211) })
    await flush()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'send_message')).toHaveLength(0)

    await act(async () => {
      resolveSteer({ op: 'turn_steered', session_id: sid, turn_id: 'turn-race-1', disposition: 'unknown', steer_seq: 212, reason: 'grace' })
      await steerPromise
    })
    await flush()
    expect(useAppStore.getState().queuedMessagesBySession[sid]).toHaveLength(0)
    expect(el.querySelector('[data-steer-outcome="unknown"]')).not.toBeNull()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'send_message')).toHaveLength(0)

    // Case B: turn_completed fires while steer_turn is in flight -> resolves `queued_after_active` -> drains strictly once
    cmdSpy.mockClear()
    await act(async () => {
      startLiveTurn(sid, 'turn-race-2', 'anthropic-api', 220)
      useAppStore.getState().enqueueComposerMessage(sid, 'Race queued item')
    })
    await flush()
    const qB = useAppStore.getState().queuedMessagesBySession[sid]
    await act(async () => { steerPromise = useAppStore.getState().steerActiveTurn(sid, 'turn-race-2', qB[0].text, { queueItemId: qB[0].id }) })
    await act(async () => { completeLiveTurn(sid, 'turn-race-2', 221) })
    await flush()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'send_message')).toHaveLength(0)

    await act(async () => {
      resolveSteer({ op: 'turn_steered', session_id: sid, turn_id: 'turn-race-2', disposition: 'queued_after_active', steer_seq: 222, reason: null })
      await steerPromise
    })
    await flush()
    const sent = cmdSpy.mock.calls.filter(([c]) => c.op === 'send_message' && c.text === 'Race queued item')
    expect(sent).toHaveLength(1)
  })

  it('blocks drain on turn_cancelled/turn_failed, slow refreshSessionSnapshot after steer error, and cancel_turn failure in interruptAndRequeueQueued', async () => {
    const sid = await setupDemo()
    const el = await renderNode(<ComposerHarness sessionId={sid} />)
    const origCmd = demo.command.bind(demo)
    const origQuery = demo.query.bind(demo)
    let resolveSteer!: (res: CommandResponse) => void
    let rejectSteer!: (err: unknown) => void
    let rejectCancel!: (err: unknown) => void
    let releaseSlowLoad: (() => void) | null = null
    let holdLoadSession = false
    let holdCancel = false
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation((req) => {
      if (req.op === 'steer_turn') return new Promise<CommandResponse>((res, rej) => { resolveSteer = res; rejectSteer = rej })
      if (req.op === 'cancel_turn' && holdCancel) return new Promise<CommandResponse>((_, rej) => { rejectCancel = rej })
      return origCmd(req)
    })
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'load_session' && holdLoadSession) {
        return new Promise<QueryResponse>((resolve) => { releaseSlowLoad = () => resolve(origQuery(req)) })
      }
      return origQuery(req)
    })

    // B1a: turn_cancelled -> steer resolves queued_after_active (0 send_message); turn_failed -> steer resolves injected with remaining queue (0 send_message)
    await act(async () => {
      startLiveTurn(sid, 'turn-b1a-1', 'anthropic-api', 230)
      useAppStore.getState().enqueueComposerMessage(sid, 'Cancel-race item')
      useAppStore.getState().enqueueComposerMessage(sid, 'Trailing queued item')
    })
    const q1 = useAppStore.getState().queuedMessagesBySession[sid]
    let p!: Promise<unknown>
    await act(async () => { p = useAppStore.getState().steerActiveTurn(sid, 'turn-b1a-1', q1[0].text, { queueItemId: q1[0].id }) })
    await act(async () => {
      useAppStore.getState().applyStreamDelta({ kind: 'turn_cancelled', session_id: sid, turn_id: 'turn-b1a-1', bot_id: 'bot-architect', attempt_epoch: 1, seq: 231, cleanup: 'confirmed' })
      resolveSteer({ op: 'turn_steered', session_id: sid, turn_id: 'turn-b1a-1', disposition: 'queued_after_active', steer_seq: 232, reason: null })
      await p
    })
    await flush()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'send_message')).toHaveLength(0)

    await act(async () => { startLiveTurn(sid, 'turn-b1a-2', 'anthropic-api', 240) })
    await act(async () => { p = useAppStore.getState().steerActiveTurn(sid, 'turn-b1a-2', q1[0].text, { queueItemId: q1[0].id }) })
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed', session_id: sid, turn_id: 'turn-b1a-2', bot_id: 'bot-architect', attempt_epoch: 1, seq: 241,
        failure: 'chain_exhausted', error: { code: 'backend_unavailable', message: 'boom', retryable: true, recovery_action: { kind: 'none' } }, per_slot_reasons: [],
      })
      resolveSteer({ op: 'turn_steered', session_id: sid, turn_id: 'turn-b1a-2', disposition: 'injected', steer_seq: 242, reason: null })
      await p
    })
    await flush()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'send_message')).toHaveLength(0)

    // B1b: turn_completed + slow load_session; steer_turn rejects -> slow load_session resolves -> strictly 0 send_message
    holdLoadSession = true
    await act(async () => { startLiveTurn(sid, 'turn-b1b-1', 'anthropic-api', 250) })
    const qRem = useAppStore.getState().queuedMessagesBySession[sid]
    await act(async () => { p = useAppStore.getState().steerActiveTurn(sid, 'turn-b1b-1', qRem[0].text, { queueItemId: qRem[0].id }) })
    await act(async () => { completeLiveTurn(sid, 'turn-b1b-1', 251) })
    await act(async () => {
      rejectSteer(new ProtocolErrorException({ code: 'backend_unavailable', message: 'steer failed', retryable: true, recovery_action: { kind: 'none' } }))
      await p
    })
    holdLoadSession = false
    await act(async () => { releaseSlowLoad?.() })
    await flush()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'send_message')).toHaveLength(0)

    // B2: cancel_turn rejects on claude-code -> buttons locked while in flight, returns false, 0 send_message, item restored, lock cleared
    holdCancel = true
    cmdSpy.mockClear()
    await act(async () => {
      startLiveTurn(sid, 'turn-b2-1', 'claude-code', 260)
      useAppStore.getState().enqueueComposerMessage(sid, 'Second row stays locked during cancel')
    })
    await flush()
    const qB2 = useAppStore.getState().queuedMessagesBySession[sid]
    let requeuePromise!: Promise<boolean>
    await act(async () => { requeuePromise = useAppStore.getState().interruptAndRequeueQueued(sid, qB2[0].id) })
    expect(useAppStore.getState().steeringInFlightBySession[sid]).toBe(true)
    expect(el.querySelector<HTMLButtonElement>(`[data-queued-edit="${qB2[1].id}"]`)!.disabled).toBe(true)
    expect(el.querySelector<HTMLButtonElement>(`[data-queued-delete="${qB2[1].id}"]`)!.disabled).toBe(true)
    expect(el.querySelector<HTMLButtonElement>(`[data-queued-steer="${qB2[1].id}"]`)!.getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      rejectCancel(new ProtocolErrorException({ code: 'unknown_side_effect_in_flight', message: 'cancel refused', retryable: false, recovery_action: { kind: 'none' } }))
      expect(await requeuePromise).toBe(false)
    })
    await flush()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'send_message')).toHaveLength(0)
    expect(useAppStore.getState().queuedMessagesBySession[sid][0].id).toBe(qB2[0].id)
    expect(useAppStore.getState().steeringInFlightBySession[sid]).toBe(false)
    expect(el.querySelector<HTMLButtonElement>(`[data-queued-edit="${qB2[0].id}"]`)!.disabled).toBe(false)
  })
})

describe('W33A-UI: Single-Hunk CAS Revert & Line-Level @diff-comment', () => {
  it('reverts a single hunk cleanly and refreshes GetTurnDiff with conflict toast on SHA-256 mismatch', async () => {
    const sid = await setupDemo()
    const el = await renderNode(<DiffWorkbenchPane />)
    await flush()

    const hunk0Btn = el.querySelector<HTMLButtonElement>('[data-revert-hunk-btn="src/transport/client.ts:0"]')!
    expect(hunk0Btn).not.toBeNull()
    expect(hunk0Btn.getAttribute('aria-disabled')).toBeNull()

    // Disabled while a live turn is running (Hexagon Button uses aria-disabled + inert guard)
    await act(async () => { startLiveTurn(sid, 'turn-block-revert', 'anthropic-api', 300) })
    expect(hunk0Btn.getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_cancelled',
        session_id: sid,
        turn_id: 'turn-block-revert',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 301,
        cleanup: 'confirmed',
      })
    })
    expect(hunk0Btn.getAttribute('aria-disabled')).toBeNull()

    // 1. Successful hunk revert removes hunk-1 and leaves hunk-2 with rotated SHA-256
    const beforeSha = useAppStore.getState().turnDiffBySession[sid]!.files[0].current_sha256
    await act(async () => { hunk0Btn.click() })
    await flush()
    const afterDiff = useAppStore.getState().turnDiffBySession[sid]!
    expect(afterDiff.files[0].hunks).toHaveLength(1)
    expect(afterDiff.files[0].hunks[0].hunk_id).toBe('hunk-2')
    expect(afterDiff.files[0].current_sha256).not.toBe(beforeSha)

    // 2. External file edit mutates server SHA-256 -> conflict toast + automatic GetTurnDiff refresh
    const freshDiskSha = demo.w3.mutateTurnDiffFileSha(sid, 'src/transport/client.ts')
    const querySpy = vi.spyOn(demo, 'query')
    await act(async () => { el.querySelector<HTMLButtonElement>('[data-revert-hunk-btn="src/transport/client.ts:0"]')!.click() })
    await flush()
    expect(useAppStore.getState().toasts.some((t) => t.code === 'conflict')).toBe(true)
    expect(querySpy.mock.calls.some(([q]) => q.op === 'get_turn_diff')).toBe(true)
    expect(useAppStore.getState().turnDiffBySession[sid]!.files[0].current_sha256).toBe(freshDiskSha)
  })

  it('supports inline @diff-comment with Escape isolation, 1024B/16 limits, composer chips, send payload, and failure restore', async () => {
    const sid = await setupDemo()
    const parentEscSpy = vi.fn()
    const el = await renderNode(
      <div onKeyDown={(e) => { if (e.key === 'Escape') parentEscSpy() }}>
        <DiffWorkbenchPane />
        <ComposerHarness sessionId={sid} />
      </div>,
    )
    await flush()

    // Open inline form (0 modals) and verify Escape isolates even from native window keydown listeners
    const windowEscSpy = vi.fn()
    const onWinKeyDown = (e: KeyboardEvent) => { if (e.key === 'Escape') windowEscSpy() }
    window.addEventListener('keydown', onWinKeyDown)
    try {
      const lineBtn = el.querySelector<HTMLButtonElement>('[data-diff-line-comment-btn="src/transport/client.ts:new:2"]')!
      await act(async () => { lineBtn.click() })
      expect(el.querySelector('[data-slot="diff-inline-comment-form"]')).not.toBeNull()
      expect(el.querySelectorAll('dialog, [role="dialog"]').length).toBe(0)

      const input = el.querySelector<HTMLTextAreaElement>('[data-diff-comment-input]')!
      await act(async () => {
        input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
      })
      expect(el.querySelector('[data-slot="diff-inline-comment-form"]')).toBeNull()
      expect(parentEscSpy).not.toHaveBeenCalled()
      expect(windowEscSpy).not.toHaveBeenCalled()

      // Reopen and verify Escape on Cancel button is also isolated from window
      await act(async () => { lineBtn.click() })
      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-diff-comment-cancel]')!.dispatchEvent(
          new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }),
        )
      })
      expect(el.querySelector('[data-slot="diff-inline-comment-form"]')).toBeNull()
      expect(windowEscSpy).not.toHaveBeenCalled()

      // Reopen, test >1024 UTF-8 byte validation (multi-byte CJK) + CRLF normalization + u32 bound + hunk_id sanitization
      await act(async () => { lineBtn.click() })
      const reopenedInput = el.querySelector<HTMLTextAreaElement>('[data-diff-comment-input]')!
      await act(async () => { setTextValue(reopenedInput, '中'.repeat(342)) }) // 1026 UTF-8 bytes > 1024
      expect(el.querySelector('[data-diff-comment-error]')).not.toBeNull()
      expect(el.querySelector<HTMLButtonElement>('[data-diff-comment-submit]')!.getAttribute('aria-disabled')).toBe('true')
      expect(
        useAppStore.getState().addDiffAnnotation(sid, {
          rel_path: 'src/transport/client.ts', hunk_id: 'hunk-1', side: 'new', start_line: 2, end_line: 2,
          comment: 'a'.repeat(MAX_DIFF_ANNOTATION_COMMENT_BYTES + 1),
        }).ok,
      ).toBe(false)
      expect(
        useAppStore.getState().addDiffAnnotation(sid, {
          rel_path: 'src/transport/client.ts', side: 'new', start_line: 1, end_line: 0x1_0000_0000, comment: 'Overflow',
        }).ok,
      ).toBe(false)

      // Submit valid CRLF comment -> normalized to LF & appears as removable chip in ChatComposer
      await act(async () => { setTextValue(reopenedInput, 'Guard against stale epoch\r\nCheck line 2') })
      await act(async () => { el.querySelector<HTMLButtonElement>('[data-diff-comment-submit]')!.click() })
      expect(el.querySelector('[data-slot="diff-inline-comment-form"]')).toBeNull()
      expect(el.querySelector('[data-slot="diff-annotation-chips"]')).not.toBeNull()
      expect(useAppStore.getState().pendingDiffAnnotationsBySession[sid][0].ref.comment).toBe('Guard against stale epoch\nCheck line 2')

      // Unsafe hunk_id is omitted cleanly; enforce max 16 annotations per message
      await act(async () => {
        const sanitized = useAppStore.getState().addDiffAnnotation(sid, {
          rel_path: 'src/transport/client.ts', hunk_id: 'bad hunk\n!', side: 'new', start_line: 3, end_line: 3, comment: 'Note 1',
        })
        expect(sanitized.ok && sanitized.item.ref.hunk_id).toBeUndefined()
        for (let i = 2; i < MAX_DIFF_ANNOTATIONS_PER_MESSAGE; i += 1) {
          expect(
            useAppStore.getState().addDiffAnnotation(sid, {
              rel_path: 'src/transport/client.ts', side: 'new', start_line: 3, end_line: 3, comment: `Note ${i}`,
            }).ok,
          ).toBe(true)
        }
        expect(
          useAppStore.getState().addDiffAnnotation(sid, {
            rel_path: 'src/transport/client.ts', side: 'new', start_line: 3, end_line: 3, comment: '17th note rejected',
          }),
        ).toEqual({ ok: false, errorKey: 'diff.annotationLimitError' })
      })

      // Remove via chip button back down to 1 annotation for send tests
      const allPending = useAppStore.getState().pendingDiffAnnotationsBySession[sid]
      for (const item of allPending.slice(1)) {
        await act(async () => { el.querySelector<HTMLButtonElement>(`[data-remove-diff-annotation="${item.id}"]`)!.click() })
      }
      expect(useAppStore.getState().pendingDiffAnnotationsBySession[sid]).toHaveLength(1)

      // Send failure MUST merge-preserve both original AND annotations added mid-flight
      const origCmd = demo.command.bind(demo)
      vi.spyOn(demo, 'command').mockImplementationOnce(async () => {
        useAppStore.getState().addDiffAnnotation(sid, {
          rel_path: 'src/transport/client.ts', side: 'new', start_line: 3, end_line: 3, comment: 'Added while failing',
        })
        throw new ProtocolErrorException({
          code: 'backend_unavailable', message: 'Simulated failure', retryable: true, recovery_action: { kind: 'none' },
        })
      }).mockImplementation(origCmd)
      await act(async () => {
        expect(await useAppStore.getState().sendMessage(sid, 'Address my diff comment')).toBe(false)
      })
      expect(useAppStore.getState().pendingDiffAnnotationsBySession[sid].map((a) => a.ref.comment)).toEqual([
        'Guard against stale epoch\nCheck line 2',
        'Added while failing',
      ])

      // Send success attaches diff_annotations on wire and clears pending list
      await act(async () => {
        expect(await useAppStore.getState().sendMessage(sid, 'Address my diff comment')).toBe(true)
      })
      expect(useAppStore.getState().pendingDiffAnnotationsBySession[sid]).toHaveLength(0)
      expect(demo.w3.w33a.sentDiffAnnotationsBySession[sid]).toHaveLength(1)
      expect(demo.w3.w33a.sentDiffAnnotationsBySession[sid][0][0]).toMatchObject({
        rel_path: 'src/transport/client.ts', hunk_id: 'hunk-1', side: 'new', start_line: 2,
        comment: 'Guard against stale epoch\nCheck line 2',
      })
    } finally {
      window.removeEventListener('keydown', onWinKeyDown)
    }
  })

  it('isolates revertingHunkBySession across sessions and resets all W33A transient fields on setClient', async () => {
    const sidA = await setupDemo()
    const createdB = await useAppStore.getState().createNewSession()
    const sidB = createdB!.session_id
    const diffA = (await useAppStore.getState().loadTurnDiff(sidA, null))!
    const diffB = (await useAppStore.getState().loadTurnDiff(sidB, null))!

    const origCmd = demo.command.bind(demo)
    let releaseA!: () => void
    vi.spyOn(demo, 'command').mockImplementation((req) => {
      if (req.op === 'revert_turn_hunk' && req.session_id === sidA) {
        return new Promise<CommandResponse>((resolve) => { releaseA = () => resolve(origCmd(req)) })
      }
      return origCmd(req)
    })

    const revertA = useAppStore.getState().revertTurnHunk(sidA, diffA.turn_id!, 'src/transport/client.ts', 0, diffA.files[0].current_sha256!)
    expect(useAppStore.getState().revertingHunkBySession[sidA]).toBe('src/transport/client.ts:0')
    // Session B reverts concurrently without being blocked by Session A's lock
    expect(await useAppStore.getState().revertTurnHunk(sidB, diffB.turn_id!, 'src/transport/client.ts', 0, diffB.files[0].current_sha256!)).toBe('reverted')
    releaseA()
    expect(await revertA).toBe('reverted')

    useAppStore.setState({
      lastSteerOutcomeBySession: {
        [sidA]: { turnId: 'turn-1', disposition: 'unknown', preview: 'Pending check', reason: null, updatedAtMs: Date.now() },
      },
      steeringInFlightBySession: { [sidA]: true },
      revertingHunkBySession: { [sidA]: 'src/transport/client.ts:0' },
    })
    useAppStore.getState().addDiffAnnotation(sidA, {
      rel_path: 'src/transport/client.ts', side: 'new', start_line: 2, end_line: 2, comment: 'Clean me on client switch',
    })

    await useAppStore.getState().setClient(new DemoTransport({ streamDelayMs: 0 }))
    const s = useAppStore.getState()
    expect(s.lastSteerOutcomeBySession).toEqual({})
    expect(s.steeringInFlightBySession).toEqual({})
    expect(s.pendingDiffAnnotationsBySession).toEqual({})
    expect(s.revertingHunkBySession).toEqual({})
  })
})
