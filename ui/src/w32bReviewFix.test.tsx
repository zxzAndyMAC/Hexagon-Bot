// W32B-UI-PARITY Round-1 Review Fix Regression Tests (B1, B3, B4, B5, N2, N3).
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import '@/i18n'
import i18n from '@/i18n'
import { App } from '@/App'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException, type HexClient } from '@/transport/client'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ThinkingBlock } from '@/components/chat/ThinkingBlock'
import { LiveTurnMessageItem } from '@/components/chat/ChatMessageItem'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let container: HTMLDivElement | null = null
let demo: DemoTransport

const flush = () => new Promise<void>((r) => setTimeout(r, 0))

async function mountApp(): Promise<HTMLDivElement> {
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(
      <TooltipProvider>
        <App />
      </TooltipProvider>,
    )
  })
  await flush()
  return container
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('W32B Round-1 Review Fixes (B1-B5 + N1-N3)', () => {
  it('B1: StyledSelect inside Radix modal Dialog has pointer-events-auto, selects via pointerdown+mousedown, and keeps GlobalSettingsDialog open', async () => {
    await mountApp()
    await act(async () => {
      useAppStore.getState().openSettingsOnTab('general')
    })
    await flush()

    const dialog = document.querySelector('[data-slot="global-settings-dialog"]')!
    expect(dialog).not.toBeNull()

    const editorTrigger = dialog.querySelector<HTMLButtonElement>('[data-setting-preferred-editor]')!
    expect(editorTrigger).not.toBeNull()
    await act(async () => {
      editorTrigger.click()
    })

    const menu = document.querySelector<HTMLDivElement>('[data-slot="styled-select-menu"]')!
    expect(menu).not.toBeNull()
    expect(menu.className).toContain('pointer-events-auto')

    // Escape closes ONLY the select menu and keeps parent GlobalSettingsDialog open
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    expect(document.querySelector('[data-slot="styled-select-menu"]')).toBeNull()
    expect(document.querySelector('[data-slot="global-settings-dialog"]')).not.toBeNull()

    // Re-open menu and select "Cursor" via pointerdown followed by mousedown -> single update & dialog stays open
    await act(async () => {
      editorTrigger.click()
    })
    const openMenu = document.querySelector<HTMLDivElement>('[data-slot="styled-select-menu"]')!
    const cursorOption = [...openMenu.querySelectorAll<HTMLButtonElement>('[role="option"]')].find((b) =>
      b.textContent?.includes('Cursor'),
    )!
    expect(cursorOption).not.toBeNull()

    await act(async () => {
      if (typeof PointerEvent !== 'undefined') {
        cursorOption.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true }))
      }
      cursorOption.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }))
    })
    await flush()

    expect(document.querySelector('[data-slot="styled-select-menu"]')).toBeNull()
    expect(document.querySelector('[data-slot="global-settings-dialog"]')).not.toBeNull()
    expect(useAppStore.getState().appSettings.preferred_editor).toBe('cursor')
  })

  it('B3: LiveTurnMessageItem sets data-streaming-caret="true" on .msg-body.live with ZERO sibling .hx-caret-breathe span', async () => {
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
    const bots = useAppStore.getState().bots

    await act(async () => {
      root!.render(
        <TooltipProvider>
          <LiveTurnMessageItem
            liveTurn={{
              turn_id: 'turn-b3',
              attempt_epoch: 1,
              bot_id: bots[0].bot_id,
              backend_id: 'claude-code',
              model_id: 'claude-sonnet-4-5',
              reasoning: '',
              reasoning_elapsed_ms: 0,
              live_tok_per_sec: 42,
              tool_receipts: [],
              text: 'Streaming paragraph text.',
            }}
            sessionId="sess-b3"
            isGroupChat={false}
            switched={false}
            bots={bots}
            resolveBotAvatar={() => undefined}
            backendDisplayName={(id) => id}
            forcedExpandedCalls={{}}
            highlightedCallId={null}
            resolvingToolApprovalId={null}
          />
        </TooltipProvider>,
      )
    })

    const liveBody = container.querySelector('.msg-body.live')!
    expect(liveBody).not.toBeNull()
    expect(liveBody.getAttribute('data-streaming-caret')).toBe('true')
    expect(container.querySelector('.hx-caret-breathe')).toBeNull()
    expect(liveBody.querySelector('span[data-streaming-caret]')).toBeNull()
  })

  it('B4: ThinkingBlock keeps [data-reasoning-body] mounted inside .hx-thinking-grid[data-open="false"] and never recreates setInterval on durationMs prop updates', async () => {
    vi.useFakeTimers()
    const setIntervalSpy = vi.spyOn(window, 'setInterval')

    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)

    await act(async () => {
      root!.render(<ThinkingBlock summary="Step 1" live durationMs={100} />)
    })
    expect(setIntervalSpy).toHaveBeenCalledTimes(1)

    // Streaming delta updates durationMs & summary while live remains true -> must NOT recreate setInterval
    await act(async () => {
      root!.render(<ThinkingBlock summary="Step 1\nStep 2" live durationMs={400} />)
    })
    await act(async () => {
      root!.render(<ThinkingBlock summary="Step 1\nStep 2\nStep 3" live durationMs={900} />)
    })
    expect(setIntervalSpy).toHaveBeenCalledTimes(1)

    // Collapse on stream completion -> body stays mounted inside grid[data-open="false"] for 180ms height transition
    await act(async () => {
      root!.render(<ThinkingBlock summary="Step 1\nStep 2\nStep 3" live={false} durationMs={1200} />)
    })
    const grid = container.querySelector('.hx-thinking-grid')!
    expect(grid.getAttribute('data-open')).toBe('false')
    const body = grid.querySelector('[data-reasoning-body]')!
    expect(body).not.toBeNull()
    expect(body.getAttribute('aria-hidden')).toBe('true')
  })

  it('B5: setSessionPermissionMode(full_autonomy) & addMcpServer track nativePromptPendingCount and recover cleanly on resolve and user_cancelled', async () => {
    const el = await mountApp()
    const sid = useAppStore.getState().activeSessionId!

    // 1. Deferred nativeCommand for setSessionPermissionMode('full_autonomy') -> banner visible while pending, 0 on resolve
    let resolvePerm!: (val: unknown) => void
    const nativeMock = vi.fn(
      () =>
        new Promise((resolve) => {
          resolvePerm = resolve
        }),
    )
    ;(demo as unknown as HexClient).nativeCommand = nativeMock as unknown as HexClient['nativeCommand']

    let permPromise!: Promise<boolean>
    await act(async () => {
      permPromise = useAppStore.getState().setSessionPermissionMode(sid, 'full_autonomy')
    })
    expect(useAppStore.getState().nativePromptPendingCount).toBe(1)
    expect(el.querySelector('[data-slot="native-prompt-banner"]')).not.toBeNull()

    await act(async () => {
      resolvePerm({ op: 'session_permission_mode_updated', session_id: sid, mode: 'full_autonomy' })
      await permPromise
    })
    expect(useAppStore.getState().nativePromptPendingCount).toBe(0)
    expect(el.querySelector('[data-slot="native-prompt-banner"]')).toBeNull()

    // 2. Deferred nativeCommand for addMcpServer rejecting with user_cancelled -> resets to 0 with zero red error toast
    let rejectMcp!: (err: unknown) => void
    ;(demo as unknown as HexClient).nativeCommand = vi.fn(
      () =>
        new Promise((_, reject) => {
          rejectMcp = reject
        }),
    ) as unknown as HexClient['nativeCommand']

    useAppStore.setState({ toasts: [] })
    let mcpPromise!: Promise<unknown>
    await act(async () => {
      mcpPromise = useAppStore.getState().addMcpServer({
        name: 'local-fs',
        transport: { kind: 'stdio', command: 'npx', args: ['-y', 'mcp-fs'], env_keys: [] },
      })
    })
    expect(useAppStore.getState().nativePromptPendingCount).toBe(1)
    expect(el.querySelector('[data-slot="native-prompt-banner"]')).not.toBeNull()

    await act(async () => {
      rejectMcp(
        new ProtocolErrorException({
          code: 'user_cancelled',
          message: 'User cancelled native approval',
          retryable: false,
          recovery_action: { kind: 'none' },
        }),
      )
      await mcpPromise
    })
    expect(useAppStore.getState().nativePromptPendingCount).toBe(0)
    expect(el.querySelector('[data-slot="native-prompt-banner"]')).toBeNull()
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'err')).toBe(false)
  })

  it('N2 & N3: setClient resets transient desktop state and RichToolReceiptCard shows native confirm label for approved_session even when requires_host_approval_receipt is false', async () => {
    // N2: dirty transient states reset cleanly on setClient
    useAppStore.setState({
      nativePromptPendingCount: 3,
      rejectedAttachmentsBySession: {
        'sess-old': [{ id: 'r1', code: 'payload_too_large', message: 'too big' }],
      },
      splitLayout: '2x2',
      splitPaneSessionIds: ['sess-a', 'sess-b', 'sess-c', 'sess-d'],
      focusedPaneIndex: 2,
    })
    const freshDemo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(freshDemo)
    expect(useAppStore.getState().nativePromptPendingCount).toBe(0)
    expect(useAppStore.getState().rejectedAttachmentsBySession).toEqual({})
    expect(useAppStore.getState().splitLayout).toBe('1x1')
    expect(useAppStore.getState().splitPaneSessionIds).toEqual([null])
    expect(useAppStore.getState().focusedPaneIndex).toBe(0)

    // N3: approved_session displays waitingSystemConfirm even when requires_host_approval_receipt === false
    let releaseApproval!: () => void
    const onResolve = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          releaseApproval = resolve
        }),
    )

    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
    await act(async () => {
      root!.render(
        <TooltipProvider>
          <RichToolReceiptCard
            turnId="turn-n3"
            sessionId="sess-n3"
            receipt={{
              call_id: 'call-n3',
              tool_name: 'shell',
              tier: 'write_or_command_card',
              status: 'running',
              affected_target: 'npm test',
              summary: 'Run tests',
              payload: {
                kind: 'approval',
                approval_id: 'appr-n3',
                tool_name: 'shell',
                target: 'npm test',
                tier: 'l2',
                requires_host_approval_receipt: false,
                resolution: null,
              },
            }}
            onResolveApproval={onResolve}
          />
        </TooltipProvider>,
      )
    })

    const approveSessionBtn = container.querySelector<HTMLButtonElement>('[data-tool-approve-session="appr-n3"]')!
    await act(async () => {
      approveSessionBtn.click()
    })
    expect(approveSessionBtn.textContent).toContain('Waiting for confirmation')

    await act(async () => {
      releaseApproval()
    })
    await flush()
  })
})
