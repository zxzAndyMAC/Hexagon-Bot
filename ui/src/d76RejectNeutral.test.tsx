// D76-UI-REJECT-NEUTRAL Regression Suite
// 1. User-rejected approval card renders neutrally under zh-CN & en (keeps data-tool-status="failed",
//    localized toolCard.rejected badge + toolCard.rejectedByUser summary + neutral Ban icon + bg-ink-3 dot,
//    0 text-red-ink, 0 bg-red, no 失败, no "User denied tool execution").
// 2. Genuine execution failure control (non-approval tool failure + approved_once execution failure)
//    preserves red XCircle / text-red-ink, localized Failed/失败 badge, and original error summary.
// 3. ChatMessageItem & LiveTurnMessageItem under zh-CN localize the rejected-action sentinel only when
//    accompanied by a rejected approval receipt, never mistranslate without one, and preserve raw wire
//    "Requested action was rejected." in replyToBySession[sid].excerpt (INV-D68-01) for both Reply button
//    and localized text selection + Quick Reply.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { CanonicalSessionSnapshot, TimelineEntry, ToolReceiptSummary } from '@hexagon/protocol-ts'
import { LiveTurnMessageItem } from '@/components/chat/ChatMessageItem'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { ChatView } from '@/components/views/ChatView'
import { TooltipProvider } from '@/components/ui/tooltip'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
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

function tokensOf(el: Element): string[] {
  return (el.getAttribute('class') ?? '').split(/\s+/).filter(Boolean)
}

function makeRejectedApprovalReceipt(overrides?: Partial<ToolReceiptSummary>): ToolReceiptSummary {
  return {
    call_id: 'call-reject-1',
    tool_name: 'write_file',
    tier: 'write_or_command_card',
    status: 'failed',
    summary: 'User denied tool execution',
    payload: {
      kind: 'approval',
      approval_id: 'appr-reject-1',
      tool_name: 'write_file',
      target: 'src/demo.ts',
      tier: 'l1',
      requires_host_approval_receipt: false,
      resolution: 'rejected',
    },
    ...overrides,
  }
}

function makeApprovedOnceFailedReceipt(): ToolReceiptSummary {
  return {
    call_id: 'call-approved-fail-1',
    tool_name: 'write_file',
    tier: 'write_or_command_card',
    status: 'failed',
    summary: 'Permission denied writing src/demo.ts',
    payload: {
      kind: 'approval',
      approval_id: 'appr-once-fail-1',
      tool_name: 'write_file',
      target: 'src/demo.ts',
      tier: 'l1',
      requires_host_approval_receipt: false,
      resolution: 'approved_once',
    },
  }
}

function makeNonApprovalFailedReceipt(): ToolReceiptSummary {
  return {
    call_id: 'call-bash-fail-1',
    tool_name: 'run_command',
    tier: 'write_or_command_card',
    status: 'failed',
    summary: 'Command exited with status 1',
    payload: {
      kind: 'bash',
      command: 'npm test',
      exit_code: 1,
      stderr_tail: 'AssertionError: expected 1 to be 2',
    },
  }
}

function makeAssistantEntry(
  sessionId: string,
  seq: number,
  turnId: string,
  text: string,
  toolReceipts: ToolReceiptSummary[] = [],
): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1765700000000 + seq * 1000,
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

beforeEach(async () => {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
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

describe('D76-UI-REJECT-NEUTRAL: RichToolReceiptCard user-rejected neutrality vs genuine failure', () => {
  it.each([
    {
      lang: 'zh-CN',
      expectedBadge: '已拒绝',
      expectedSummary: '已由你拒绝执行',
      forbiddenFailedLabel: '失败',
    },
    {
      lang: 'en',
      expectedBadge: 'Rejected',
      expectedSummary: 'Declined by you',
      forbiddenFailedLabel: 'Failed',
    },
  ])(
    'renders user-rejected approval card neutrally under $lang with 0 red tokens and data-tool-status="failed"',
    async ({ lang, expectedBadge, expectedSummary, forbiddenFailedLabel }) => {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      const receipt = makeRejectedApprovalReceipt()
      const el = await mountNode(
        <RichToolReceiptCard receipt={receipt} turnId="turn-reject-1" sessionId="sess-demo-repo" />,
      )

      const card = el.querySelector<HTMLElement>('[data-tool-call-id="call-reject-1"]')!
      expect(card).not.toBeNull()
      expect(card.getAttribute('data-tool-status')).toBe('failed')

      const headerBtn = card.querySelector<HTMLButtonElement>('button[aria-expanded]')!
      expect(headerBtn.getAttribute('aria-expanded')).toBe('false')
      expect(headerBtn.textContent).toContain(expectedBadge)
      expect(headerBtn.textContent).toContain(expectedSummary)
      expect(headerBtn.textContent).not.toContain(forbiddenFailedLabel)
      expect(headerBtn.textContent).not.toContain('失败')
      expect(headerBtn.textContent).not.toContain('User denied tool execution')

      // Neutral Ban status icon (text-ink-3), never red XCircle
      const statusSvg = headerBtn.querySelector('svg')!
      expect(statusSvg).not.toBeNull()
      expect(tokensOf(statusSvg)).toContain('text-ink-3')
      expect(tokensOf(statusSvg)).not.toContain('text-red-ink')
      expect(card.querySelector('.lucide-ban')).not.toBeNull()
      expect(card.querySelector('.lucide-circle-x')).toBeNull()

      // Expand details and verify approval resolution dot uses neutral bg-ink-3 (never bg-red)
      await act(async () => {
        headerBtn.click()
      })
      expect(headerBtn.getAttribute('aria-expanded')).toBe('true')
      const resolutionPill = card.querySelector<HTMLElement>('[data-approval-resolution="rejected"]')!
      expect(resolutionPill).not.toBeNull()
      expect(resolutionPill.textContent).toContain(expectedBadge)
      const resolutionDot = resolutionPill.querySelector('span[aria-hidden="true"]')!
      expect(resolutionDot).not.toBeNull()
      expect(tokensOf(resolutionDot)).toContain('bg-ink-3')
      expect(tokensOf(resolutionDot)).not.toContain('bg-red')

      // Strict 0 red tokens and 0 leaked error/English strings anywhere inside expanded card
      const allDescendants = Array.from(card.querySelectorAll('*'))
      expect(allDescendants.filter((node) => tokensOf(node).includes('text-red-ink'))).toHaveLength(0)
      expect(allDescendants.filter((node) => tokensOf(node).includes('bg-red'))).toHaveLength(0)
      expect(card.textContent).not.toContain('失败')
      expect(card.textContent).not.toContain('User denied tool execution')
    },
  )

  it.each([
    { lang: 'zh-CN', expectedFailedBadge: '失败' },
    { lang: 'en', expectedFailedBadge: 'Failed' },
  ])(
    'keeps red XCircle, text-red-ink, failed badge, and original error summary for genuine execution failures under $lang',
    async ({ lang, expectedFailedBadge }) => {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      const nonApprovalReceipt = makeNonApprovalFailedReceipt()
      const approvedOnceFailReceipt = makeApprovedOnceFailedReceipt()

      const el = await mountNode(
        <div>
          <RichToolReceiptCard receipt={nonApprovalReceipt} turnId="turn-fail-bash" sessionId="sess-demo-repo" />
          <RichToolReceiptCard receipt={approvedOnceFailReceipt} turnId="turn-fail-approved" sessionId="sess-demo-repo" />
        </div>,
      )

      for (const { callId, expectedSummary } of [
        {
          callId: 'call-bash-fail-1',
          expectedSummary: lang === 'zh-CN' ? '命令未产生输出' : 'Command produced no output',
        },
        { callId: 'call-approved-fail-1', expectedSummary: 'Permission denied writing src/demo.ts' },
      ]) {
        const card = el.querySelector<HTMLElement>(`[data-tool-call-id="${callId}"]`)!
        expect(card).not.toBeNull()
        expect(card.getAttribute('data-tool-status')).toBe('failed')

        const headerBtn = card.querySelector<HTMLButtonElement>('button[aria-expanded]')!
        expect(headerBtn.textContent).toContain(expectedFailedBadge)
        expect(headerBtn.textContent).toContain(expectedSummary)

        const statusSvg = headerBtn.querySelector('svg')!
        expect(tokensOf(statusSvg)).toContain('text-red-ink')
        expect(card.querySelector('.lucide-circle-x')).not.toBeNull()
        expect(card.querySelector('.lucide-ban')).toBeNull()

        const redHeaderEls = Array.from(headerBtn.querySelectorAll('*')).filter((node) =>
          tokensOf(node).includes('text-red-ink'),
        )
        // Icon + summary + right badge all carry text-red-ink
        expect(redHeaderEls.length).toBeGreaterThanOrEqual(3)
      }
    },
  )
})

describe('D76-UI-REJECT-NEUTRAL: ChatMessageItem & LiveTurnMessageItem sentinel localization + INV-D68-01', () => {
  it('localizes exact rejected-action sentinel in ChatMessageItem, leaves ordinary English prose verbatim, and preserves wire INV-D68-01 excerpt on Reply & Quick Reply', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    const sid = 'sess-demo-repo'
    await act(async () => {
      await useAppStore.getState().selectSession(sid)
    })
    const baseSnap = useAppStore.getState().snapshots[sid]!

    const rejectedEntry = makeAssistantEntry(sid, 1, 'turn-reject-msg', 'Requested action was rejected.', [
      makeRejectedApprovalReceipt(),
    ])
    const ordinaryProseControlEntry = makeAssistantEntry(
      sid,
      2,
      'turn-plain-prose',
      'Configuration update completed without changes.',
      [],
    )
    const approvedControlEntry = makeAssistantEntry(
      sid,
      3,
      'turn-approved-prose',
      'Write failed due to filesystem permission error.',
      [makeApprovedOnceFailedReceipt()],
    )

    const currentSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 3,
      entries: [rejectedEntry, ordinaryProseControlEntry, approvedControlEntry],
      summary: { ...baseSnap.summary, is_running: false },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: { ...s.snapshots, [sid]: currentSnap },
      }))
    })

    const el = await mountNode(<ChatView />)

    // 1. Exact rejected-action sentinel displays zh-CN localized text
    const msgHost1 = el.querySelector<HTMLElement>('[data-msg-menu-host="asst-1"]')!
    expect(msgHost1).not.toBeNull()
    expect(msgHost1.textContent?.trim()).toBe('已按你的决定取消该操作。')
    expect(msgHost1.textContent).not.toContain('Requested action was rejected.')

    // 2. Negative controls: ordinary non-sentinel English prose renders verbatim
    const msgHost2 = el.querySelector<HTMLElement>('[data-msg-menu-host="asst-2"]')!
    expect(msgHost2).not.toBeNull()
    expect(msgHost2.textContent?.trim()).toBe('Configuration update completed without changes.')
    expect(msgHost2.textContent).not.toContain('已按你的决定取消该操作。')

    const msgHost3 = el.querySelector<HTMLElement>('[data-msg-menu-host="asst-3"]')!
    expect(msgHost3).not.toBeNull()
    expect(msgHost3.textContent?.trim()).toBe('Write failed due to filesystem permission error.')
    expect(msgHost3.textContent).not.toContain('已按你的决定取消该操作。')

    // 3. Clicking [data-msg-reply] on sentinel message emits raw wire-canonical English into replyToBySession[sid].excerpt
    const replyBtn1 = el.querySelector<HTMLButtonElement>('[data-entry-seq="1"] [data-msg-reply]')!
    expect(replyBtn1).not.toBeNull()
    await act(async () => {
      replyBtn1.click()
    })
    expect(useAppStore.getState().replyToBySession[sid]?.excerpt).toBe('Requested action was rejected.')

    // Clear reply state before testing selection + Quick Reply
    await act(async () => {
      useAppStore.getState().setReplyTo(sid, null)
    })
    expect(useAppStore.getState().replyToBySession[sid]).toBeNull()

    // 4. Selecting localized Chinese text + right-clicking Quick Reply STILL emits raw English (INV-D68-01)
    const getSelectionSpy = vi.spyOn(window, 'getSelection').mockReturnValue({
      isCollapsed: false,
      rangeCount: 1,
      anchorNode: msgHost1,
      focusNode: msgHost1,
      toString: () => '已按你的决定取消该操作。',
    } as unknown as Selection)

    await act(async () => {
      msgHost1.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }))
    })
    const quickReplyItem = document.querySelector<HTMLElement>('[data-ctx-item="quickReply"]')!
    expect(quickReplyItem).not.toBeNull()
    await act(async () => {
      quickReplyItem.click()
    })
    getSelectionSpy.mockRestore()

    expect(useAppStore.getState().replyToBySession[sid]?.excerpt).toBe('Requested action was rejected.')
  })

  it('localizes exact rejected-action sentinel in LiveTurnMessageItem under zh-CN and leaves ordinary prose untouched', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    const bots = useAppStore.getState().bots
    const el = await mountNode(
      <div>
        <LiveTurnMessageItem
          liveTurn={{
            turn_id: 'live-reject-1',
            attempt_epoch: 1,
            bot_id: 'bot-architect',
            backend_id: 'agy',
            model_id: 'gemini-4-neon',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [makeRejectedApprovalReceipt()],
            text: 'Requested action was rejected.',
          }}
          sessionId="sess-demo-repo"
          isGroupChat={false}
          switched={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
        />
        <LiveTurnMessageItem
          liveTurn={{
            turn_id: 'live-control-1',
            attempt_epoch: 1,
            bot_id: 'bot-architect',
            backend_id: 'agy',
            model_id: 'gemini-4-neon',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            text: 'Streaming ordinary prose from assistant.',
          }}
          sessionId="sess-demo-repo"
          isGroupChat={false}
          switched={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
        />
      </div>,
    )

    const liveRejectBody = el.querySelector<HTMLElement>('[data-turn-id="live-reject-1"] [data-streaming-caret="true"]')!
    expect(liveRejectBody).not.toBeNull()
    expect(liveRejectBody.textContent?.trim()).toBe('已按你的决定取消该操作。')
    expect(liveRejectBody.textContent).not.toContain('Requested action was rejected.')

    const liveControlBody = el.querySelector<HTMLElement>('[data-turn-id="live-control-1"] [data-streaming-caret="true"]')!
    expect(liveControlBody).not.toBeNull()
    expect(liveControlBody.textContent?.trim()).toBe('Streaming ordinary prose from assistant.')
    expect(liveControlBody.textContent).not.toContain('已按你的决定取消该操作。')
  })
})
