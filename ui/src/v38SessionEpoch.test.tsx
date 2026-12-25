// V38-DELTA-UI-EPOCH Behavioral Test Suite (item:692 · In-Place Context Epoch UI · §1.6 compaction_limit=3).
// 0 .skip/.only, 0 act(...) warnings.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  Bot,
  CanonicalSessionSnapshot,
  CommandRequest,
  Group,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import i18n from './i18n'
import { ACTIONS, DEFAULTS, bindingFor } from './keymap'
import { useAppStore } from './store'
import {
  DEFAULT_EPOCH_POLICY,
  EMPTY_SESSION_EPOCH_BUCKET,
  UUID_V7_RE,
  readReminderCompactionCount,
  selectSessionContextEpochBucket,
  serializeEpochPolicyForWire,
} from './stores/sessionEpochSlice'
import { DemoTransport } from './transport/demoTransport'
import { TooltipProvider } from './components/ui/tooltip'
import { ContextRingTrigger } from './components/chat/ContextWindowPopover'
import { ChatMessageList } from './components/chat/ChatMessageList'
import { EpochConfirmBanner } from './components/chat/EpochConfirmBanner'
import { ChatComposer } from './components/chat/ChatComposer'
import { ChatHeader } from './components/chat/ChatHeader'
import { EpochPolicyCard } from './components/chat/EpochPolicyCard'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let activeRoot: Root | null = null
let activeContainer: HTMLDivElement | null = null

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  const container = document.createElement('div')
  document.body.appendChild(container)
  activeContainer = container
  const root = createRoot(container)
  activeRoot = root
  await act(async () => {
    root.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

async function unmountNode(): Promise<void> {
  if (activeRoot) {
    const r = activeRoot
    activeRoot = null
    await act(async () => {
      r.unmount()
    })
  }
  if (activeContainer) {
    activeContainer.remove()
    activeContainer = null
  }
}

async function flush(ms = 20): Promise<void> {
  await act(async () => {
    await new Promise((r) => setTimeout(r, ms))
  })
}

function setInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
  el.dispatchEvent(new Event('change', { bubbles: true }))
}

let demo: DemoTransport

beforeEach(async () => {
  await i18n.changeLanguage('en')
  localStorage.clear()
  demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
})

afterEach(async () => {
  await unmountNode()
  vi.restoreAllMocks()
})

describe('V38-DELTA-UI-EPOCH: Slice guards, §1.6 policy defaults & 4 stream events', () => {
  it('returns frozen EMPTY_SESSION_EPOCH_BUCKET on miss, enforces per-session busy lock, stale-client guard & reset on client swap', async () => {
    const missA = selectSessionContextEpochBucket(useAppStore.getState().contextEpochsBySession, 'non-existent')
    const missB = selectSessionContextEpochBucket(useAppStore.getState().contextEpochsBySession, null)
    expect(missA).toBe(EMPTY_SESSION_EPOCH_BUCKET)
    expect(missB).toBe(EMPTY_SESSION_EPOCH_BUCKET)
    expect(Object.isFrozen(EMPTY_SESSION_EPOCH_BUCKET)).toBe(true)

    const sid = useAppStore.getState().activeSessionId!
    let resolvePending!: (val: Awaited<ReturnType<DemoTransport['command']>>) => void
    const origCmd = demo.command.bind(demo)
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation((req: CommandRequest) => {
      if (req.op === 'rotate_context_epoch') {
        return new Promise((resolve) => { resolvePending = resolve })
      }
      return origCmd(req)
    })

    // First call acquires busy lock; concurrent second call is dropped synchronously.
    const p1 = useAppStore.getState().rotateContextEpoch({ sessionId: sid, scope: { kind: 'whole_room' } })
    const p2 = useAppStore.getState().rotateContextEpoch({ sessionId: sid, scope: { kind: 'whole_room' } })
    expect(await p2).toBeNull()
    expect(cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').length).toBe(1)

    // Client swap invalidates stale in-flight response & resets context epoch state.
    const freshDemo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(freshDemo)
    })
    resolvePending({
      op: 'context_epoch_rotated', rotation_id: '01950000-0000-7000-8000-000000009999',
      session_id: sid, divider_seq: 99, active_epochs: [], tokens_before: 1000, tokens_after: 100,
    })
    expect(await p1).toBeNull()
    expect(useAppStore.getState().contextEpochsBySession).toEqual({})
    expect(useAppStore.getState().globalContextEpochPolicy.compaction_limit).toBe(3)
    expect(useAppStore.getState().globalContextEpochPolicy.threshold_pct).toBeNull()
  })

  it('verifies §1.6 default policy (compaction_limit=3, threshold_pct=null), explicit null wire serialization, and compaction_count snooze +1', async () => {
    const sid = useAppStore.getState().activeSessionId!
    expect(DEFAULT_EPOCH_POLICY.compaction_limit).toBe(3)
    expect(DEFAULT_EPOCH_POLICY.threshold_pct).toBeNull()

    // Explicit null serialization anti-rebound check
    const wireOff = serializeEpochPolicyForWire({ ...DEFAULT_EPOCH_POLICY, compaction_limit: null, threshold_pct: null })
    expect(Object.prototype.hasOwnProperty.call(wireOff, 'compaction_limit')).toBe(true)
    expect(wireOff.compaction_limit).toBeNull()
    expect(Object.prototype.hasOwnProperty.call(wireOff, 'threshold_pct')).toBe(true)
    expect(wireOff.threshold_pct).toBeNull()
    const serialized = JSON.stringify(wireOff)
    expect(serialized).toContain('"compaction_limit":null')
    expect(serialized).toContain('"threshold_pct":null')

    // Save compaction_limit: null and verify reload does NOT rebound back to 3
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      await useAppStore.getState().setContextEpochPolicy(sid, { ...DEFAULT_EPOCH_POLICY, compaction_limit: null })
    })
    const setCall = cmdSpy.mock.calls.find(([r]) => r.op === 'set_epoch_policy')
    expect(setCall).toBeDefined()
    expect(JSON.stringify(setCall![0])).toContain('"compaction_limit":null')
    await act(async () => {
      await useAppStore.getState().refreshContextEpochPolicy(sid)
    })
    expect(useAppStore.getState().contextEpochsBySession[sid]?.policyEffective?.compaction_limit).toBeNull()

    // Restore default compaction_limit: 3 -> compact 3 times triggers reminder -> snooze stays quiet -> 4th triggers again
    await act(async () => {
      await useAppStore.getState().setContextEpochPolicy(sid, { ...DEFAULT_EPOCH_POLICY, compaction_limit: 3 })
      await useAppStore.getState().refreshContextEpochs(sid, true)
    })
    for (let i = 1; i <= 2; i += 1) {
      await act(async () => { await useAppStore.getState().compactSessionContext(sid, null) })
      expect(useAppStore.getState().contextEpochsBySession[sid]?.reminderBanner).toBeNull()
    }
    await act(async () => { await useAppStore.getState().compactSessionContext(sid, null) })
    await flush(25)
    expect(useAppStore.getState().contextEpochsBySession[sid]?.reminderBanner?.compactionCount).toBe(3)

    // Snooze (+1): silent if 3 re-emitted, wakes on 4th compaction
    await act(async () => {
      useAppStore.getState().dismissContextEpochBanner(sid, 'reminder', { snooze: true })
    })
    await flush(20)
    expect(useAppStore.getState().contextEpochsBySession[sid]?.reminderBanner).toBeNull()
    await act(async () => {
      useAppStore.getState().applyContextEpochStreamDelta({
        kind: 'epoch_reminder_suggested', session_id: sid, bot_ids: [], used_pct: 60, reason: 'compaction_limit:3', seq: 900,
      })
    })
    expect(useAppStore.getState().contextEpochsBySession[sid]?.reminderBanner).toBeNull()
    await act(async () => { await useAppStore.getState().compactSessionContext(sid, null) })
    await flush(25)
    expect(useAppStore.getState().contextEpochsBySession[sid]?.reminderBanner?.compactionCount).toBe(4)
  })

  it('dispatches all 4 StreamDeltaEvent context epoch variants cleanly in store.ts', async () => {
    const sid = useAppStore.getState().activeSessionId!
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'epoch_reminder_suggested', session_id: sid, bot_ids: ['bot-architect'], used_pct: 74, reason: 'threshold', seq: 501,
      })
    })
    expect(useAppStore.getState().contextEpochsBySession[sid]?.reminderBanner?.usedPct).toBe(74)

    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'rotation_confirm_suggested', session_id: sid, proposal_id: 'prop-1',
        scope: { kind: 'whole_room' }, inherit_mode: 'handoff_capsule', focus_hint: 'auth',
        carry_over_prompt: null, confidence_bps: 7600, reason: 'nl_medium', seq: 502,
      })
    })
    expect(useAppStore.getState().contextEpochsBySession[sid]?.confirmProposal?.proposalId).toBe('prop-1')

    const rot = await useAppStore.getState().rotateContextEpoch({ sessionId: sid, scope: { kind: 'whole_room' } })
    expect(rot).not.toBeNull()
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'context_epoch_rotated', session_id: sid, rotation_id: rot!.rotation_id, divider_seq: rot!.divider_seq, seq: 503,
      })
    })
    await flush(25)
    expect(useAppStore.getState().contextEpochsBySession[sid]?.confirmProposal).toBeNull()
    expect(useAppStore.getState().contextEpochsBySession[sid]?.reminderBanner).toBeNull()

    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'context_epoch_reverted', session_id: sid, rotation_id: rot!.rotation_id, seq: 504,
      })
    })
    await flush(25)
    expect(useAppStore.getState().contextEpochsBySession[sid]?.loading).toBe(false)
  })
})

describe('V38-DELTA-UI-EPOCH: ContextWindowPopover, keymap, group high-watermark & native CLI caveats', () => {
  it('registers shift+mod+K with 0 conflicts, focuses CTA on shortcut, supports 3 inherit modes, focus_hint stability, native CLI caveat & group >=70% select', async () => {
    expect(bindingFor('rotateContextEpoch')).toBe('shift+mod+K')
    const allDefaults = Object.values(DEFAULTS)
    expect(new Set(allDefaults).size).toBe(allDefaults.length)
    expect(ACTIONS.some((a) => a.id === 'rotateContextEpoch')).toBe(true)

    const sid = useAppStore.getState().activeSessionId!
    const bots: Bot[] = useAppStore.getState().bots
    const group: Group = useAppStore.getState().groups[0] ?? {
      group_id: 'grp-1', display_name: 'Core Team', member_bot_ids: bots.slice(0, 3).map((b) => b.bot_id),
      policy: { routing_mode: 'smart', max_bot_hops: 3, loop_breaker_enabled: true }, created_at_ms: Date.now(), updated_at_ms: Date.now(),
    }
    const members = bots.slice(0, 3)
    const baseBackend = useAppStore.getState().backends[0]
    const cliBackend: AgentBackendStatus = {
      ...baseBackend,
      backend_id: 'claude-cli',
      kind: 'cli',
      display_name: 'Claude CLI',
    }

    // Create a real group session with high context usage so demo memberUsage reflects realistic per-member %
    const groupSession = await useAppStore.getState().createNewSession(
      { kind: 'group_chat', group_id: group.group_id },
      { kind: 'unbound' },
      'Group Rotation Test',
    )
    const groupSid = groupSession?.session_id ?? sid
    // Seed 160k/200k (80%) usage -> Demo group factors (1.0, 0.56, 0.92) yield ~80%, ~45%, ~74%
    const demoSessions = (demo as unknown as { sessions: Map<string, CanonicalSessionSnapshot> }).sessions
    const gSnap = demoSessions.get(groupSid)
    if (gSnap) {
      gSnap.context_usage = { used_tokens: 160_000, window_tokens: 200_000, auto_compact_threshold_pct: 80 }
    }

    await mountNode(
      <ContextRingTrigger
        sessionId={groupSid}
        usage={{ used_tokens: 160_000, window_tokens: 200_000, auto_compact_threshold_pct: 80 }}
        activeGroup={group}
        activeGroupMembers={members}
        activeBackend={cliBackend}
        onCompact={async () => true}
      />,
    )

    // Open via shift+mod+K shortcut (Ctrl+Shift+K on non-mac / Cmd+Shift+K on mac)
    await act(async () => {
      const mac = /Mac|iPhone|iPad/.test(navigator.userAgent)
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'K', code: 'KeyK', shiftKey: true, metaKey: mac, ctrlKey: !mac, bubbles: true }))
    })
    await flush(40)
    const popover = document.querySelector('[data-slot="context-window-popover"]')
    expect(popover).not.toBeNull()

    // Focus hint input ALWAYS rendered; enabled for handoff_capsule, disabled for memory_only / clean_slate
    const focusInput = popover!.querySelector<HTMLInputElement>('[data-context-focus-hint]')!
    expect(focusInput.disabled).toBe(false)

    await act(async () => { popover!.querySelector<HTMLButtonElement>('[data-inherit-mode-btn="clean_slate"]')!.click() })
    expect(focusInput.disabled).toBe(true)
    expect(popover!.querySelector('[data-native-cli-clean-caveat]')).not.toBeNull()

    await act(async () => { popover!.querySelector<HTMLButtonElement>('[data-inherit-mode-btn="handoff_capsule"]')!.click() })
    expect(focusInput.disabled).toBe(false)
    expect(popover!.querySelector('[data-native-cli-clean-caveat]')).toBeNull()

    // Select high-watermark >=70% members (member 0 ~80% selected, member 1 ~45% unselected)
    await act(async () => { popover!.querySelector<HTMLButtonElement>('[data-select-high-watermark-btn]')!.click() })
    const row0Checked = popover!.querySelector<HTMLInputElement>(`[data-member-usage-row="${members[0].bot_id}"] input`)!.checked
    const row1Checked = popover!.querySelector<HTMLInputElement>(`[data-member-usage-row="${members[1].bot_id}"] input`)!.checked
    expect(row0Checked).toBe(true)
    expect(row1Checked).toBe(false)

    // Switch to policy sub-view and back (0 native <select>)
    await act(async () => { popover!.querySelector<HTMLButtonElement>('[data-popover-open-policy-btn]')!.click() })
    expect(document.querySelector('[data-slot="context-policy-subview"]')).not.toBeNull()
    expect(document.querySelectorAll('[data-slot="context-policy-subview"] select').length).toBe(0)
    await act(async () => { document.querySelector<HTMLButtonElement>('[data-popover-policy-back-btn]')!.click() })
    expect(document.querySelector('[data-slot="context-main-subview"]')).not.toBeNull()

    // Click primary New session CTA -> in-place rotation
    await act(async () => { document.querySelector<HTMLButtonElement>('[data-context-new-session-cta]')!.click() })
    await flush(30)
    const snap = useAppStore.getState().snapshots[groupSid]
    expect(snap.entries.some((e) => e.kind.kind === 'context_epoch_divider')).toBe(true)
  })
})

describe('V38-DELTA-UI-EPOCH: ContextEpochDivider folding, Virtuoso, capsule CAS edit & honest Undo', () => {
  it('folds sealed segments in normal flow & Virtuoso (>150 entries), displays honest savings badge, edits capsule with CAS, and enforces non-destructive Undo', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const bots = useAppStore.getState().bots
    // Ensure segment 1 has committed messages before rotating so folding has entries to fold
    await act(async () => {
      await useAppStore.getState().sendMessage(sid, 'First segment architectural note')
    })
    await flush(50)
    const rot = await useAppStore.getState().rotateContextEpoch({
      sessionId: sid, scope: { kind: 'whole_room' }, inheritMode: 'handoff_capsule', focusHint: 'Preserve auth decisions',
    })
    expect(rot).not.toBeNull()
    await flush(20)

    const snap = useAppStore.getState().snapshots[sid] as CanonicalSessionSnapshot
    const origLen = snap.entries.length
    const host = await mountNode(
      <div data-slot="chat-scroll-region" style={{ height: 400, overflowY: 'auto' }}>
        <ChatMessageList
          entries={snap.entries}
          sessionId={sid}
          isGroupChat={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
          onForkFromHere={vi.fn(async () => null)}
        />
      </div>,
    )

    // Underlying entries array is never mutated
    expect(snap.entries.length).toBe(origLen)
    // Divider rendered with honest ~ savings badge
    const badge = host.querySelector('[data-divider-savings-badge]')
    expect(badge?.textContent).toContain('~')

    // Previous segment folded by default -> expand -> collapse
    const foldBtn = host.querySelector<HTMLButtonElement>('[data-divider-fold-btn]')!
    expect(foldBtn.getAttribute('aria-expanded')).toBe('false')
    const countBeforeExpand = host.querySelectorAll('[data-entry-kind="user_message"], [data-entry-kind="assistant_message"]').length
    await act(async () => { foldBtn.click() })
    expect(foldBtn.getAttribute('aria-expanded')).toBe('true')
    const countAfterExpand = host.querySelectorAll('[data-entry-kind="user_message"], [data-entry-kind="assistant_message"]').length
    expect(countAfterExpand).toBeGreaterThan(countBeforeExpand)

    // Open inline 6-field capsule drawer & edit with CAS expected_revision
    const capBtn = host.querySelector<HTMLButtonElement>('[data-divider-capsule-btn]')!
    await act(async () => { capBtn.click() })
    await flush(25)
    expect(host.querySelector('[data-slot="context-epoch-capsule-drawer"]')).not.toBeNull()

    await act(async () => { host.querySelector<HTMLButtonElement>('[data-capsule-edit-btn]')!.click() })
    const goalInp = host.querySelector<HTMLInputElement>('[data-capsule-goal-input]')!
    await act(async () => { setInputValue(goalInp, 'Updated CAS Goal') })
    // Esc cancels without saving
    await act(async () => { goalInp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
    expect(host.querySelector('[data-capsule-goal-input]')).toBeNull()

    // Re-open edit and save
    await act(async () => { host.querySelector<HTMLButtonElement>('[data-capsule-edit-btn]')!.click() })
    const goalInp2 = host.querySelector<HTMLInputElement>('[data-capsule-goal-input]')!
    await act(async () => { setInputValue(goalInp2, 'Committed CAS Goal') })
    await act(async () => { host.querySelector<HTMLButtonElement>('[data-capsule-save-btn]')!.click() })
    await flush(25)
    expect(host.querySelector('[data-slot="context-epoch-capsule-drawer"]')?.textContent).toContain('Committed CAS Goal')

    // Golden-window Undo turns divider into quiet Reverted row
    await act(async () => { host.querySelector<HTMLButtonElement>('[data-divider-undo-btn]')!.click() })
    await flush(30)
    await unmountNode()

    const revertedSnap = useAppStore.getState().snapshots[sid]
    const hostRev = await mountNode(
      <ChatMessageList
        entries={revertedSnap.entries}
        sessionId={sid}
        isGroupChat={false}
        bots={bots}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
      />,
    )
    expect(hostRev.querySelector('[data-divider-reverted="true"]')).not.toBeNull()
    expect(hostRev.querySelector('[data-divider-undo-btn]')).toBeNull()
    await unmountNode()

    // Post-new-message Undo fails non-destructively & shows Fork overflow menu; honest fallback when telemetry absent
    const noTelemetryDivider: TimelineEntry = {
      seq: 200, session_id: sid, timestamp_ms: Date.now(),
      kind: {
        kind: 'context_epoch_divider', rotation_id: 'rot-no-tel', scope: { kind: 'whole_room' },
        inherit_mode: 'memory_only', epoch_no: 2, capsule_id: null, tokens_before: null, tokens_after: null,
        measurement_source: 'unavailable', trigger_source: 'manual_ui', undo_state: 'unavailable_has_new_messages',
      },
    }
    const longEntries: TimelineEntry[] = [
      ...Array.from({ length: 155 }, (_, i) => ({
        seq: i + 1, session_id: sid, timestamp_ms: Date.now() - (200 - i) * 1000,
        kind: { kind: 'user_message' as const, text: `Historical msg ${i + 1}`, attachments: [], mentions: [] },
      })),
      noTelemetryDivider,
      { seq: 201, session_id: sid, timestamp_ms: Date.now(), kind: { kind: 'user_message', text: 'New seg message', attachments: [], mentions: [] } },
    ]
    const forkSpy = vi.fn(async () => null)
    const virtHost = await mountNode(
      <div data-slot="chat-scroll-region" style={{ height: 480, overflowY: 'auto' }}>
        <ChatMessageList
          entries={longEntries}
          sessionId={sid}
          isGroupChat={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
          onForkFromHere={forkSpy}
        />
      </div>,
    )
    expect(virtHost.querySelector('[data-slot="chat-message-list"]')?.getAttribute('data-virtualized')).toBe('true')
    expect(virtHost.querySelector('[data-divider-savings-badge]')?.textContent).toBe('Fresh context window started')
    await act(async () => { virtHost.querySelector<HTMLButtonElement>('[data-divider-overflow-btn]')!.click() })
    await act(async () => { virtHost.querySelector<HTMLButtonElement>('[data-divider-fork-prev-btn]')!.click() })
    expect(forkSpy).toHaveBeenCalledWith(155)
  })
})

describe('V38-DELTA-UI-EPOCH: EpochConfirmBanner, Slash Commands, EpochHistoryDrawer & EpochPolicyCard', () => {
  it('enforces single-slot banner priority, non-focus-stealing role=status, NL send-as-normal zero text loss, CleanSlate downgrade & global policy room-only fallback', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const bots = useAppStore.getState().bots
    const sendNormalSpy = vi.fn()
    const input = document.createElement('input')
    document.body.appendChild(input)
    input.focus()

    // Seed BOTH reminder and confirm proposal -> confirm wins priority
    useAppStore.getState().applyStreamDelta({
      kind: 'epoch_reminder_suggested', session_id: sid, bot_ids: [bots[0].bot_id], used_pct: 75, reason: 'compaction_limit:3', seq: 700,
    })
    useAppStore.getState().setLocalContextEpochConfirmProposal(sid, {
      sessionId: sid, proposalId: 'nl-med-1', scope: { kind: 'whole_room' }, inheritMode: 'handoff_capsule',
      focusHint: null, carryOverPrompt: null, confidenceBps: 7200, reason: 'nl_medium', seq: 701,
      rawUserMessage: 'maybe start fresh on login timeout',
    })

    const host = await mountNode(
      <EpochConfirmBanner sessionId={sid} isGroupChat={false} activeGroupMembers={[]} bots={bots} onSendNormalMessage={sendNormalSpy} />,
    )
    const banner = host.querySelector<HTMLElement>('[data-slot="epoch-confirm-banner"]')!
    expect(banner.getAttribute('role')).toBe('status')
    expect(banner.getAttribute('aria-live')).toBe('polite')
    expect(banner.getAttribute('data-banner-kind')).toBe('confirm')
    // Must NEVER steal typing focus from existing input
    expect(document.activeElement).toBe(input)

    // Send as normal preserves raw text with zero loss
    await act(async () => { host.querySelector<HTMLButtonElement>('[data-banner-secondary-btn]')!.click() })
    expect(sendNormalSpy).toHaveBeenCalledWith('maybe start fresh on login timeout')
    // Now underlying compaction reminder surfaces cleanly
    expect(host.querySelector('[data-slot="epoch-confirm-banner"]')?.getAttribute('data-banner-kind')).toBe('compaction_reminder')
    expect(host.querySelector('[data-slot="epoch-confirm-banner"]')?.textContent).toContain('3')

    // CleanSlate confirm offers downgrade to smart handoff
    await act(async () => {
      useAppStore.getState().setLocalContextEpochConfirmProposal(sid, {
        sessionId: sid, proposalId: 'nl-clean-1', scope: { kind: 'whole_room' }, inheritMode: 'clean_slate',
        focusHint: null, carryOverPrompt: null, confidenceBps: 9000, reason: 'nl_clean', seq: 702,
      })
    })
    expect(host.querySelector('[data-banner-downgrade-handoff-btn]')).not.toBeNull()

    // Global policy confirm offers room-only fallback
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      useAppStore.getState().setLocalContextEpochConfirmProposal(sid, {
        sessionId: sid, proposalId: 'nl-pol-1', scope: { kind: 'whole_room' }, inheritMode: 'handoff_capsule',
        focusHint: null, carryOverPrompt: null, confidenceBps: 9000, reason: 'global_policy', seq: 703,
        pendingGlobalPolicy: { ...DEFAULT_EPOCH_POLICY, compaction_limit: 5 },
      })
    })
    await act(async () => { host.querySelector<HTMLButtonElement>('[data-banner-room-only-policy-btn]')!.click() })
    await flush(25)
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'set_epoch_policy' && r.session_id === sid)).toBe(true)
    input.remove()
  })

  it('handles /new variants, /clear (draft vs empty), /epochs drawer open, and preserves /compact & /model in ChatComposer', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const cmdSpy = vi.spyOn(demo, 'command')
    const backendOpenSpy = vi.fn()
    const textareaRef = { current: null as HTMLTextAreaElement | null }

    const host = await mountNode(
      <ChatComposer
        sessionId={sid}
        mac={true}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={null}
        activeGroupMembers={[]}
        activeBackend={null}
        activeModel="demo"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={backendOpenSpy}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={textareaRef}
        onOpenFilePicker={() => {}}
        onSend={async () => {}}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )
    const ta = host.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    const sendCmd = async (text: string) => {
      await act(async () => { setInputValue(ta, text) })
      await act(async () => { ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
      await flush(25)
    }

    await sendCmd('/new clean')
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'rotate_context_epoch' && r.inherit_mode === 'clean_slate')).toBe(true)

    await sendCmd('/new memory')
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'rotate_context_epoch' && r.inherit_mode === 'memory_only')).toBe(true)

    await sendCmd('/new auth focus note')
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'rotate_context_epoch' && r.focus_hint === 'auth focus note')).toBe(true)

    // /clear with extra text only clears draft; bare /clear triggers reversible rotation
    const rotCountBeforeClearText = cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').length
    await sendCmd('/clear extra draft text')
    expect(cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').length).toBe(rotCountBeforeClearText)
    expect(useAppStore.getState().draftsBySession[sid] ?? '').toBe('')

    await sendCmd('/clear')
    expect(cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').length).toBe(rotCountBeforeClearText + 1)

    await sendCmd('/epochs')
    expect(useAppStore.getState().contextEpochsBySession[sid]?.drawerOpen).toBe(true)

    await sendCmd('/model')
    expect(backendOpenSpy).toHaveBeenCalledWith(true)

    await sendCmd('/compact keep tests')
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'compact_session_context' && r.focus_hint === 'keep tests')).toBe(true)
  })

  it('hides ChatHeader pill at 1 segment, shows at >=2 segments, supports drawer rename, archive/unarchive, search->expand->jump & focus hygiene', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const bot = useAppStore.getState().bots[0]
    await act(async () => { await useAppStore.getState().refreshContextEpochs(sid, true) })

    const headerProps = {
      sessionId: sid, sessionTitle: 'Demo Chat', isColdStart: false, isStreaming: false,
      target: { kind: 'direct_bot' as const, bot_id: bot.bot_id }, targetName: bot.display_name,
      activeBot: bot, activeGroup: null, activeGroupMembers: [], workspace: { kind: 'unbound' as const },
      trustedWorkspaces: [], isTauriMode: false, openPopover: null,
      onOpenPopoverChange: () => {}, onPopoverCloseAutoFocus: () => {}, onPickTarget: () => {},
    }

    const host = await mountNode(<ChatHeader {...headerProps} />)
    // 0 DOM at 1 segment
    expect(host.querySelector('[data-epoch-history-trigger]')).toBeNull()

    // Rotate to segment 2 -> pill appears
    await act(async () => {
      await useAppStore.getState().rotateContextEpoch({ sessionId: sid, scope: { kind: 'single_bot', bot_id: bot.bot_id }, focusHint: 'Phase Two' })
    })
    await flush(30)
    const trigger = host.querySelector<HTMLButtonElement>('[data-epoch-history-trigger]')!
    expect(trigger).not.toBeNull()

    // Open drawer -> Esc closes and restores focus to trigger pill
    await act(async () => { trigger.click() })
    await flush(20)
    expect(document.querySelector('[data-slot="epoch-history-drawer"]')).not.toBeNull()
    await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
    await flush(20)
    expect(document.querySelector('[data-slot="epoch-history-drawer"]')).toBeNull()
    expect(document.activeElement).toBe(trigger)

    // Re-open -> rename -> archive -> unarchive
    await act(async () => { trigger.click() })
    await flush(20)
    await act(async () => { document.querySelector<HTMLButtonElement>('[data-epoch-drawer-item="2"] [data-epoch-rename-btn]')!.click() })
    const renameInp = document.querySelector<HTMLInputElement>('[data-epoch-rename-input]')!
    await act(async () => { setInputValue(renameInp, 'Renamed Segment Two') })
    await act(async () => { renameInp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
    await flush(25)
    expect(document.querySelector('[data-epoch-drawer-item="2"] [data-epoch-item-title]')?.textContent).toBe('Renamed Segment Two')

    await act(async () => { document.querySelector<HTMLButtonElement>('[data-epoch-drawer-item="1"] [data-epoch-archive-btn]')!.click() })
    await flush(25)
    expect(document.querySelector('[data-slot="epoch-archived-footer"]')).not.toBeNull()
    await act(async () => { document.querySelector<HTMLButtonElement>('[data-epoch-archived-toggle]')!.click() })
    await act(async () => { document.querySelector<HTMLButtonElement>('[data-epoch-unarchive-btn]')!.click() })
    await flush(25)
    expect(document.querySelector('[data-slot="epoch-archived-footer"]')).toBeNull()

    // Search hit click auto-expands folded segment, sets highlightedMessageSeq, and does NOT snap focus back to trigger
    const firstMsgEntry = useAppStore.getState().snapshots[sid].entries.find((e) => e.kind.kind === 'user_message' || e.kind.kind === 'assistant_message')
    if (firstMsgEntry && (firstMsgEntry.kind.kind === 'user_message' || firstMsgEntry.kind.kind === 'assistant_message')) {
      const searchWord = firstMsgEntry.kind.text.trim().split(/\s+/)[0]
      const searchInp = document.querySelector<HTMLInputElement>('[data-epoch-drawer-search]')!
      await act(async () => { setInputValue(searchInp, searchWord) })
      const hitBtn = document.querySelector<HTMLButtonElement>(`[data-epoch-search-hit-seq="${firstMsgEntry.seq}"]`)!
      expect(hitBtn).not.toBeNull()
      await act(async () => { hitBtn.click() })
      await flush(20)
      expect(useAppStore.getState().highlightedMessageSeq).toEqual({ sessionId: sid, seq: firstMsgEntry.seq })
      expect(document.activeElement).not.toBe(trigger)
    }
  })

  it('renders EpochPolicyCard with 0 native <select>, 3 levers, and room override + restore global default', async () => {
    const saveSpy = vi.fn()
    const restoreSpy = vi.fn()
    const host = await mountNode(
      <EpochPolicyCard
        policy={DEFAULT_EPOCH_POLICY}
        mode="room"
        hasRoomOverride={true}
        onSave={saveSpy}
        onRestoreGlobalDefault={restoreSpy}
      />,
    )
    expect(host.querySelectorAll('select').length).toBe(0)
    expect(host.querySelector('[data-policy-compaction-pill="3"]')?.getAttribute('aria-pressed')).toBe('true')
    expect(host.querySelector('[data-policy-threshold-pill="off"]')?.getAttribute('aria-pressed')).toBe('true')

    await act(async () => { host.querySelector<HTMLButtonElement>('[data-policy-compaction-pill="off"]')!.click() })
    expect(saveSpy).toHaveBeenCalledWith(expect.objectContaining({ compaction_limit: null, threshold_pct: null }))

    await act(async () => { host.querySelector<HTMLButtonElement>('[data-policy-restore-global-btn]')!.click() })
    expect(restoreSpy).toHaveBeenCalledTimes(1)
  })
})

describe('V38-DELTA-UI-EPOCH R2 Regressions (B1–B6 + N1–N6)', () => {
  it('B1: emits canonical lowercase RFC 9562 UUIDv7 command_id on rotate/undo and rejects non-UUIDv7 in DemoTransport', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const cmdSpy = vi.spyOn(demo, 'command')
    const rot = await useAppStore.getState().rotateContextEpoch({ sessionId: sid, scope: { kind: 'whole_room' } })
    expect(rot).not.toBeNull()
    const rotCall = cmdSpy.mock.calls.find(([r]) => r.op === 'rotate_context_epoch')
    expect(rotCall).toBeDefined()
    if (rotCall && rotCall[0].op === 'rotate_context_epoch') {
      expect(UUID_V7_RE.test(rotCall[0].command_id)).toBe(true)
    }

    await useAppStore.getState().undoEpochRotation(sid, rot!.rotation_id)
    const undoCall = cmdSpy.mock.calls.find(([r]) => r.op === 'undo_epoch_rotation')
    expect(undoCall).toBeDefined()
    if (undoCall && undoCall[0].op === 'undo_epoch_rotation') {
      expect(UUID_V7_RE.test(undoCall[0].command_id)).toBe(true)
    }

    await expect(
      demo.command({
        op: 'rotate_context_epoch',
        command_id: 'rot-non-uuidv7-123',
        session_id: sid,
        scope: { kind: 'whole_room' },
      }),
    ).rejects.toThrow(/UUIDv7/i)
  })

  it('B2 & R2-B1: ignores compaction_count: 0 on threshold_pct reminders and preserves exact watermark/compaction snooze across manageContextEpoch RPC', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const bots = useAppStore.getState().bots
    await useAppStore.getState().refreshContextEpochs(sid, true)
    expect(useAppStore.getState().contextEpochsBySession[sid]?.contextEpochs.some((e) => e.status === 'active')).toBe(true)

    const rawDelta = {
      kind: 'epoch_reminder_suggested' as const,
      session_id: sid,
      bot_ids: [bots[0].bot_id],
      used_pct: 75,
      reason: 'threshold_pct',
      seq: 810,
      compaction_count: 0,
    }
    expect(readReminderCompactionCount(rawDelta)).toBeNull()
    await act(async () => {
      useAppStore.getState().applyStreamDelta(rawDelta)
    })

    const host = await mountNode(
      <EpochConfirmBanner sessionId={sid} isGroupChat={false} activeGroupMembers={[]} bots={bots} />,
    )
    const banner = host.querySelector('[data-slot="epoch-confirm-banner"]')!
    expect(banner.getAttribute('data-banner-kind')).toBe('usage_reminder')
    expect(banner.textContent).toContain('75%')
    expect(banner.textContent).not.toContain('0 times')

    // Snooze (+10% watermark) with real manageContextEpoch RPC -> MUST stay 85 (NOT overwritten to 80)
    await act(async () => { host.querySelector<HTMLButtonElement>('[data-banner-snooze-btn]')!.click() })
    await flush(50)
    expect(useAppStore.getState().contextEpochsBySession[sid]?.snoozedUntilPct).toBe(85)
    expect(useAppStore.getState().contextEpochsBySession[sid]?.snoozedUntilCompaction).toBeNull()

    await act(async () => {
      useAppStore.getState().applyStreamDelta({ ...rawDelta, used_pct: 82, seq: 811 })
    })
    expect(useAppStore.getState().contextEpochsBySession[sid]?.reminderBanner).toBeNull()
    await act(async () => {
      useAppStore.getState().applyStreamDelta({ ...rawDelta, used_pct: 86, seq: 812 })
    })
    expect(useAppStore.getState().contextEpochsBySession[sid]?.reminderBanner?.usedPct).toBe(86)

    // R2-B1: 3x compaction reminder snooze with real manageContextEpoch RPC -> snoozedUntilPct stays null, snoozedUntilCompaction === 4
    const created2 = await useAppStore.getState().createNewSession(
      { kind: 'direct_bot', bot_id: bots[0].bot_id },
      { kind: 'unbound' },
      'Compaction Snooze R2-B1',
    )
    const sid2 = created2!.session_id
    await useAppStore.getState().refreshContextEpochs(sid2, true)
    await unmountNode()
    const host2 = await mountNode(
      <EpochConfirmBanner sessionId={sid2} isGroupChat={false} activeGroupMembers={[]} bots={bots} />,
    )
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'epoch_reminder_suggested', session_id: sid2, bot_ids: [bots[0].bot_id],
        used_pct: 48, reason: 'compaction_limit:3', seq: 813,
      })
    })
    await act(async () => { host2.querySelector<HTMLButtonElement>('[data-banner-snooze-btn]')!.click() })
    await flush(50)
    expect(useAppStore.getState().contextEpochsBySession[sid2]?.snoozedUntilPct).toBeNull()
    expect(useAppStore.getState().contextEpochsBySession[sid2]?.snoozedUntilCompaction).toBe(4)
  })

  it('B3: dispatches carry_over_prompt once after successful rotation (none on failure) and resolves real directBotId', async () => {
    const bots = useAppStore.getState().bots
    const nonFirstBot = bots[1] ?? bots[0]
    const created = await useAppStore.getState().createNewSession(
      { kind: 'direct_bot', bot_id: nonFirstBot.bot_id },
      { kind: 'unbound' },
      'Non-First Direct Bot Session',
    )
    const sid = created!.session_id
    const sendNormalSpy = vi.fn()
    const cmdSpy = vi.spyOn(demo, 'command')

    // 1. Successful rotation with carry_over_prompt -> single-source dispatch via onSendNormalMessage
    useAppStore.getState().setLocalContextEpochConfirmProposal(sid, {
      sessionId: sid, proposalId: 'carry-ok', scope: { kind: 'single_bot', bot_id: nonFirstBot.bot_id },
      inheritMode: 'handoff_capsule', focusHint: null, carryOverPrompt: 'Investigate login timeout',
      confidenceBps: 7800, reason: 'nl_medium', seq: 820,
    })
    const host = await mountNode(
      <EpochConfirmBanner sessionId={sid} isGroupChat={false} activeGroupMembers={[]} bots={bots} onSendNormalMessage={sendNormalSpy} />,
    )
    await act(async () => { host.querySelector<HTMLButtonElement>('[data-banner-primary-btn]')!.click() })
    await flush(30)
    const rotCmd = cmdSpy.mock.calls.find(([r]) => r.op === 'rotate_context_epoch')
    expect(rotCmd).toBeDefined()
    if (rotCmd && rotCmd[0].op === 'rotate_context_epoch') expect(rotCmd[0].carry_over_prompt).toBeNull()
    expect(sendNormalSpy).toHaveBeenCalledTimes(1)
    expect(sendNormalSpy).toHaveBeenCalledWith('Investigate login timeout')

    // 2. Failed rotation -> MUST NOT send carry_over_prompt
    sendNormalSpy.mockClear()
    const origCmd = demo.command.bind(demo)
    cmdSpy.mockImplementationOnce((req: CommandRequest) =>
      req.op === 'rotate_context_epoch' ? Promise.reject(new Error('network_failure')) : origCmd(req),
    )
    await act(async () => {
      useAppStore.getState().setLocalContextEpochConfirmProposal(sid, {
        sessionId: sid, proposalId: 'carry-fail', scope: { kind: 'single_bot', bot_id: nonFirstBot.bot_id },
        inheritMode: 'handoff_capsule', focusHint: null, carryOverPrompt: 'Do not send on fail',
        confidenceBps: 7800, reason: 'nl_medium', seq: 821,
      })
    })
    await act(async () => { host.querySelector<HTMLButtonElement>('[data-banner-primary-btn]')!.click() })
    await flush(30)
    expect(sendNormalSpy).not.toHaveBeenCalled()

    // 3. Reminder primary CTA uses real directBotId (nonFirstBot), not bots[0]
    cmdSpy.mockClear()
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'epoch_reminder_suggested', session_id: sid, bot_ids: [], used_pct: 80, reason: 'threshold_pct', seq: 822,
      })
    })
    await act(async () => { host.querySelector<HTMLButtonElement>('[data-banner-primary-btn]')!.click() })
    await flush(30)
    const remRot = cmdSpy.mock.calls.find(([r]) => r.op === 'rotate_context_epoch')
    expect(remRot).toBeDefined()
    if (remRot && remRot[0].op === 'rotate_context_epoch') {
      expect(remRot[0].scope).toEqual({ kind: 'single_bot', bot_id: nonFirstBot.bot_id })
    }
  })

  it('B4: omits dangling aria-controls when collapsed, points to real DOM id when expanded, folds archived_in_ui bar, and renders transition row in Virtuoso', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const bots = useAppStore.getState().bots
    const entries: TimelineEntry[] = [
      ...Array.from({ length: 154 }, (_, i) => ({
        seq: i + 1, session_id: sid, timestamp_ms: Date.now() - (200 - i) * 1000,
        kind: { kind: 'user_message' as const, text: `Msg ${i + 1}`, attachments: [], mentions: [] },
      })),
      {
        seq: 155, session_id: sid, timestamp_ms: Date.now(),
        kind: {
          kind: 'context_epoch_divider', rotation_id: 'rot-b4-aria', scope: { kind: 'whole_room' },
          inherit_mode: 'handoff_capsule', epoch_no: 2, capsule_id: null, tokens_before: 100_000, tokens_after: 10_000,
          measurement_source: 'estimated', trigger_source: 'manual_ui', undo_state: 'available',
        },
      },
      { seq: 156, session_id: sid, timestamp_ms: Date.now(), kind: { kind: 'user_message', text: 'Seg 2 active', attachments: [], mentions: [] } },
    ]
    useAppStore.setState((s) => ({
      contextEpochsBySession: {
        ...s.contextEpochsBySession,
        [sid]: {
          ...selectSessionContextEpochBucket(s.contextEpochsBySession, sid),
          pendingTransition: { kind: 'summarizing', startedAtMs: Date.now() },
        },
      },
    }))

    const host = await mountNode(
      <div data-slot="chat-scroll-region" style={{ height: 480, overflowY: 'auto' }}>
        <ChatMessageList
          entries={entries}
          sessionId={sid}
          isGroupChat={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>,
    )
    // Collapsed divider MUST NOT have dangling aria-controls
    const foldBtn = host.querySelector<HTMLButtonElement>('[data-divider-fold-btn]')!
    expect(foldBtn.hasAttribute('aria-controls')).toBe(false)
    // Transition row rendered inside Virtuoso footer
    expect(host.querySelector('[data-slot="context-epoch-transition"]')).not.toBeNull()

    // Non-virtualized expanded check: aria-controls resolves to a real DOM element id
    await unmountNode()
    const shortEntries: TimelineEntry[] = [
      { seq: 1, session_id: sid, timestamp_ms: Date.now() - 2000, kind: { kind: 'user_message', text: 'Seg 1 msg', attachments: [], mentions: [] } },
      entries[154],
      entries[155],
    ]
    let currentHighlight: number | null = null
    const renderShort = (hl: number | null) => {
      currentHighlight = hl
      return (
        <ChatMessageList
          entries={shortEntries}
          sessionId={sid}
          isGroupChat={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          highlightedSeq={currentHighlight}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      )
    }
    const hostShort = await mountNode(renderShort(null))
    const foldBtnShort = hostShort.querySelector<HTMLButtonElement>('[data-divider-fold-btn]')!
    expect(foldBtnShort.hasAttribute('aria-controls')).toBe(false)
    await act(async () => { foldBtnShort.click() })
    const controlsId = foldBtnShort.getAttribute('aria-controls')
    expect(controlsId).toBeTruthy()
    expect(document.getElementById(controlsId!)).not.toBeNull()

    // Archived segment bar at timeline top hides archived segment until jumped or toggled
    await act(async () => {
      useAppStore.setState((s) => ({
        contextEpochsBySession: {
          ...s.contextEpochsBySession,
          [sid]: {
            ...selectSessionContextEpochBucket(s.contextEpochsBySession, sid),
            contextEpochs: [
              { context_epoch_id: '01950000-0000-7000-8000-000000000101', session_id: sid, bot_id: bots[0].bot_id, epoch_no: 1, status: 'sealed', archived_in_ui: true },
              { context_epoch_id: '01950000-0000-7000-8000-000000000102', session_id: sid, bot_id: bots[0].bot_id, epoch_no: 2, status: 'active', archived_in_ui: false },
            ],
          },
        },
      }))
    })
    expect(hostShort.querySelector('[data-slot="timeline-archived-segments-bar"]')).not.toBeNull()
    expect(hostShort.querySelector('[data-entry-seq="1"]')).toBeNull()
    // R2-N1: jumping via highlightedSeq into an archived segment latches archivedExpanded=true even after highlight clears
    await act(async () => { activeRoot!.render(<TooltipProvider delayDuration={0}>{renderShort(1)}</TooltipProvider>) })
    await flush(20)
    expect(hostShort.querySelector('[data-entry-seq="1"]')).not.toBeNull()
    await act(async () => { activeRoot!.render(<TooltipProvider delayDuration={0}>{renderShort(null)}</TooltipProvider>) })
    await flush(20)
    expect(hostShort.querySelector('[data-entry-seq="1"]')).not.toBeNull()
    // Manual toggle still collapses cleanly
    await act(async () => { hostShort.querySelector<HTMLButtonElement>('[data-timeline-archived-toggle]')!.click() })
    expect(hostShort.querySelector('[data-entry-seq="1"]')).toBeNull()
  })

  it('B5 & R2-B2 & N2 & N4: blocks shift+mod+K on dialog-overlay/aria-modal, toggles closed on shift+mod+K & Esc, renders member compaction badge, and debounces slider commits', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const bots = useAppStore.getState().bots
    const mac = /Mac|iPhone|iPad/.test(navigator.userAgent)
    const fireShortcut = () =>
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'K', code: 'KeyK', shiftKey: true, metaKey: mac, ctrlKey: !mac, bubbles: true }))

    await mountNode(
      <ContextRingTrigger
        sessionId={sid}
        usage={{ used_tokens: 50_000, window_tokens: 200_000 }}
        onCompact={async () => true}
      />,
    )

    // 1. Blocked by [data-slot="dialog-overlay"]
    const overlayModal = document.createElement('div')
    overlayModal.setAttribute('data-slot', 'dialog-overlay')
    document.body.appendChild(overlayModal)
    await act(async () => { fireShortcut() })
    await flush(20)
    expect(document.querySelector('[data-slot="context-window-popover"]')).toBeNull()
    overlayModal.remove()

    // 2. Blocked by [aria-modal="true"]
    const ariaModal = document.createElement('div')
    ariaModal.setAttribute('aria-modal', 'true')
    document.body.appendChild(ariaModal)
    await act(async () => { fireShortcut() })
    await flush(20)
    expect(document.querySelector('[data-slot="context-window-popover"]')).toBeNull()
    ariaModal.remove()

    // 3. Opens cleanly, toggles closed on second shift+mod+K, and closes cleanly on Esc
    await act(async () => { fireShortcut() })
    await flush(20)
    expect(document.querySelector('[data-slot="context-window-popover"]')).not.toBeNull()
    await act(async () => { fireShortcut() })
    await flush(20)
    expect(document.querySelector('[data-slot="context-window-popover"]')).toBeNull()
    await act(async () => { fireShortcut() })
    await flush(20)
    expect(document.querySelector('[data-slot="context-window-popover"]')).not.toBeNull()
    await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
    await flush(20)
    expect(document.querySelector('[data-slot="context-window-popover"]')).toBeNull()

    // R2-N4: Member compaction badge rendered in group chat popover when compaction_count > 0
    await unmountNode()
    const members = bots.slice(0, 2)
    const grp: Group = useAppStore.getState().groups[0] ?? {
      group_id: 'grp-n2', display_name: 'Compaction Group', member_bot_ids: members.map((b) => b.bot_id),
      policy: { routing_mode: 'smart', max_bot_hops: 3, loop_breaker_enabled: true }, created_at_ms: Date.now(), updated_at_ms: Date.now(),
    }
    const grpCreated = await useAppStore.getState().createNewSession({ kind: 'group_chat', group_id: grp.group_id }, { kind: 'unbound' }, 'Group Badge N2')
    const grpSid = grpCreated!.session_id
    const grpHost = await mountNode(
      <ContextRingTrigger
        sessionId={grpSid}
        usage={{ used_tokens: 150_000, window_tokens: 200_000 }}
        activeGroup={grp}
        activeGroupMembers={members}
        onCompact={async () => true}
      />,
    )
    await act(async () => { grpHost.querySelector<HTMLButtonElement>('[data-context-ring-trigger]')!.click() })
    await flush(30)
    await act(async () => {
      useAppStore.setState((s) => ({
        contextEpochsBySession: {
          ...s.contextEpochsBySession,
          [grpSid]: {
            ...selectSessionContextEpochBucket(s.contextEpochsBySession, grpSid),
            contextEpochs: [
              { context_epoch_id: '01950000-0000-7000-8000-000000000201', session_id: grpSid, bot_id: members[0].bot_id, epoch_no: 1, status: 'active', compaction_count: 2 },
            ],
            memberUsage: [
              { bot_id: members[0].bot_id, epoch_no: 1, used_tokens: 150_000, window_tokens: 200_000, used_pct: 75 },
              { bot_id: members[1].bot_id, epoch_no: 1, used_tokens: 40_000, window_tokens: 200_000, used_pct: 20 },
            ],
          },
        },
      }))
    })
    const badge = document.querySelector('[data-member-compaction-badge]')
    expect(badge).not.toBeNull()
    expect(badge?.textContent).toContain('2')

    // N4: Slider onChange updates display without RPC spam; pointerUp commits once
    await unmountNode()
    const saveSpy = vi.fn()
    const hostPol = await mountNode(<EpochPolicyCard policy={DEFAULT_EPOCH_POLICY} mode="global" onSave={saveSpy} />)
    const slider = hostPol.querySelector<HTMLInputElement>('[data-policy-compaction-slider]')!
    await act(async () => { setInputValue(slider, '7') })
    expect(saveSpy).toHaveBeenCalledTimes(0)
    expect(hostPol.querySelector('[data-policy-compaction-value]')?.textContent).toContain('7')
    await act(async () => { slider.dispatchEvent(new Event('pointerup', { bubbles: true })) })
    expect(saveSpy).toHaveBeenCalledTimes(1)
    expect(saveSpy).toHaveBeenLastCalledWith(expect.objectContaining({ compaction_limit: 7 }))
  })

  it('B6 & N1: resolves /new @member case-insensitively and by bot_id, aborts unknown @nobody without widening to whole_room, and resets on disposeTransport', async () => {
    const bots = useAppStore.getState().bots
    const group: Group = useAppStore.getState().groups[0] ?? {
      group_id: 'grp-b6', display_name: 'Team', member_bot_ids: bots.slice(0, 2).map((b) => b.bot_id),
      policy: { routing_mode: 'smart', max_bot_hops: 3, loop_breaker_enabled: true }, created_at_ms: Date.now(), updated_at_ms: Date.now(),
    }
    const members = bots.slice(0, 2)
    const created = await useAppStore.getState().createNewSession({ kind: 'group_chat', group_id: group.group_id }, { kind: 'unbound' }, 'Group Slash B6')
    const sid = created!.session_id
    const cmdSpy = vi.spyOn(demo, 'command')
    const taRef = { current: null as HTMLTextAreaElement | null }

    const host = await mountNode(
      <ChatComposer
        sessionId={sid}
        mac={true}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={group}
        activeGroupMembers={members}
        activeBackend={null}
        activeModel="demo"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={taRef}
        onOpenFilePicker={() => {}}
        onSend={async () => {}}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )
    const ta = host.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    const sendCmd = async (text: string) => {
      await act(async () => { setInputValue(ta, text) })
      await act(async () => { ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
      await flush(25)
    }

    // Case-insensitive display_name match
    await sendCmd(`/new @${members[0].display_name.toLowerCase()} keep api`)
    const call1 = cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').pop()
    expect(call1).toBeDefined()
    if (call1 && call1[0].op === 'rotate_context_epoch') {
      expect(call1[0].scope).toEqual({ kind: 'single_bot', bot_id: members[0].bot_id })
    }

    // bot_id match
    await sendCmd(`/new @${members[1].bot_id}`)
    const call2 = cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').pop()
    expect(call2).toBeDefined()
    if (call2 && call2[0].op === 'rotate_context_epoch') {
      expect(call2[0].scope).toEqual({ kind: 'single_bot', bot_id: members[1].bot_id })
    }

    // Unknown @nobody -> MUST abort with localized error toast and NEVER silently widen to whole_room
    const beforeUnknown = cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').length
    const beforeToasts = useAppStore.getState().toasts.length
    await sendCmd('/new @nobody')
    expect(cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').length).toBe(beforeUnknown)
    const afterToasts = useAppStore.getState().toasts
    expect(afterToasts.length).toBeGreaterThan(beforeToasts)
    expect(afterToasts[afterToasts.length - 1]?.tone).toBe('err')
    expect(afterToasts[afterToasts.length - 1]?.text).toContain('@nobody')

    // N1: disposeTransport clears epoch state & pendingTransition
    await act(async () => { await useAppStore.getState().disposeTransport() })
    expect(useAppStore.getState().contextEpochsBySession).toEqual({})
  })

  it('R2-B3a: empty slash list lets Enter fall through to submit messages containing /path', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const onSendSpy = vi.fn(async () => {})
    const taRef = { current: null as HTMLTextAreaElement | null }
    const host = await mountNode(
      <ChatComposer
        sessionId={sid}
        mac={true}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={null}
        activeGroupMembers={[]}
        activeBackend={null}
        activeModel="demo"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={taRef}
        onOpenFilePicker={() => {}}
        onSend={onSendSpy}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )
    const ta = host.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    await act(async () => { setInputValue(ta, 'check /nonexistent_path_xyz') })
    await act(async () => { ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
    await flush(25)
    expect(onSendSpy).toHaveBeenCalledTimes(1)
    expect(onSendSpy).toHaveBeenCalledWith(undefined, [])
    expect(useAppStore.getState().draftsBySession[sid]).toBe('check /nonexistent_path_xyz')
  })

  it('R2-B3b: /clear with attachments clears draft only without rotating or sending literal /clear', async () => {
    const sid = useAppStore.getState().activeSessionId!
    useAppStore.getState().addAttachment(sid, { kind: 'file_ref', display_path: 'README.md', mime_type: null, byte_len: 12 })
    const onSendSpy = vi.fn(async () => {})
    const cmdSpy = vi.spyOn(demo, 'command')
    const taRef = { current: null as HTMLTextAreaElement | null }
    const host = await mountNode(
      <ChatComposer
        sessionId={sid}
        mac={true}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={null}
        activeGroupMembers={[]}
        activeBackend={null}
        activeModel="demo"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={taRef}
        onOpenFilePicker={() => {}}
        onSend={onSendSpy}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )
    const ta = host.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    await act(async () => { setInputValue(ta, '/clear') })
    // Press Escape to close slash autocomplete so Enter exercises submitSend directly
    await act(async () => { ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
    await act(async () => { ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
    await flush(25)
    expect(useAppStore.getState().draftsBySession[sid] ?? '').toBe('')
    expect(onSendSpy).not.toHaveBeenCalled()
    expect(cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').length).toBe(0)
  })

  it('R2-B3c: /new @member clean and /new @member memory parse mode after @member identically to /new clean @member', async () => {
    const bots = useAppStore.getState().bots
    const members = bots.slice(0, 2)
    const group: Group = useAppStore.getState().groups[0] ?? {
      group_id: 'grp-r2b3c', display_name: 'Order Team', member_bot_ids: members.map((b) => b.bot_id),
      policy: { routing_mode: 'smart', max_bot_hops: 3, loop_breaker_enabled: true }, created_at_ms: Date.now(), updated_at_ms: Date.now(),
    }
    const created = await useAppStore.getState().createNewSession({ kind: 'group_chat', group_id: group.group_id }, { kind: 'unbound' }, 'Group Order R2-B3c')
    const sid = created!.session_id
    const cmdSpy = vi.spyOn(demo, 'command')
    const taRef = { current: null as HTMLTextAreaElement | null }
    const host = await mountNode(
      <ChatComposer
        sessionId={sid}
        mac={true}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={group}
        activeGroupMembers={members}
        activeBackend={null}
        activeModel="demo"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={taRef}
        onOpenFilePicker={() => {}}
        onSend={async () => {}}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )
    const ta = host.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    await act(async () => { setInputValue(ta, `/new @${members[0].display_name} clean`) })
    await act(async () => { ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
    await flush(25)
    const cleanCall = cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').pop()
    expect(cleanCall).toBeDefined()
    if (cleanCall && cleanCall[0].op === 'rotate_context_epoch') {
      expect(cleanCall[0].scope).toEqual({ kind: 'single_bot', bot_id: members[0].bot_id })
      expect(cleanCall[0].inherit_mode).toBe('clean_slate')
    }

    await act(async () => { setInputValue(ta, `/new @${members[1].bot_id} memory`) })
    await act(async () => { ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
    await flush(25)
    const memCall = cmdSpy.mock.calls.filter(([r]) => r.op === 'rotate_context_epoch').pop()
    expect(memCall).toBeDefined()
    if (memCall && memCall[0].op === 'rotate_context_epoch') {
      expect(memCall[0].scope).toEqual({ kind: 'single_bot', bot_id: members[1].bot_id })
      expect(memCall[0].inherit_mode).toBe('memory_only')
    }
  })
})
