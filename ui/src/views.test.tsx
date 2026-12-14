// Behavioral tests across Views 1-4:
// - View 1: Zero-popup cold start, starter chips, IME guard, 3-tier streaming, fallback trace, session switch race isolation
// - View 2: AI compose bar -> editable draft -> 1-click create & chat, Alt+↑/↓ fallback reorder + aria-live, 5s memory Toast Undo
// - View 3: D09 3-axis projection + ambiguous/blocked/unknown badges, ~ on estimated values, session row -> View 1 jump, CSV/JSON export
// - View 4: Element annotate -> UntrustedWebContent card in composer (never auto-sent), DevTools drawer, shift+mod+. CUA stop & fail-closed rejection
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { App } from '@/App'
import { ToastHost } from '@/components/ToastHost'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport } from '@/transport/demoTransport'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let demo: DemoTransport

async function mountApp(options?: ConstructorParameters<typeof DemoTransport>[0]) {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0, ...options })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()

  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(
      <TooltipProvider delayDuration={0}>
        <App autoBootstrap={false} macOverride={false} />
        <ToastHost />
      </TooltipProvider>,
    )
  })
  return host
}

async function flush() {
  await act(async () => {
    await new Promise((r) => setTimeout(r, 25))
  })
}

beforeEach(() => {
  localStorage.clear()
})

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  if (host) {
    host.remove()
    host = null
  }
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({ toasts: [], confirmReq: null, sidecarOpen: false, activeView: 'chat' })
})

describe('View 1: Instant Chat, 3-Tier Streaming & Session Race Isolation', () => {
  it('cold-starts with 0 popups, 3 starter chips, IME guard, and streams 3-tier timeline + fallback trace', async () => {
    const el = await mountApp()
    expect(el.querySelector('[data-slot="cold-start"]')).not.toBeNull()
    expect(el.querySelectorAll('[data-starter-chip]').length).toBe(3)

    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    // Typing + Enter while IME composing MUST NOT send
    await act(async () => {
      useAppStore.getState().setSessionDraft(useAppStore.getState().activeSessionId!, 'check fallback 429')
    })
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true }))
    })
    expect(el.querySelector('[data-slot="cold-start"]')).not.toBeNull()

    // Click send to stream a fallback + 3-tier reply
    const sendBtn = el.querySelector<HTMLButtonElement>('[data-send-btn]')!
    await act(async () => {
      sendBtn.click()
    })
    await flush()

    expect(el.querySelector('[data-slot="switchover-trace"]')).not.toBeNull()
    expect(el.querySelector('[data-tier="read_chip"]')).not.toBeNull()
    expect(el.querySelector('[data-tier="write_or_command_card"]')).not.toBeNull()
    expect(el.querySelector('[data-slot="reasoning-fold"]')).not.toBeNull()
  })

  it('isolates session switches: preserves per-session draft and drops stale session/epoch deltas', async () => {
    await mountApp()
    const firstId = useAppStore.getState().activeSessionId!
    expect(firstId).toBe('sess-welcome')

    // Write unsent draft in session 1
    await act(async () => {
      useAppStore.getState().setSessionDraft(firstId, 'unsent draft in welcome')
    })

    // Switch to session 2
    await act(async () => {
      await useAppStore.getState().selectSession('sess-demo-repo')
    })
    expect(useAppStore.getState().activeSessionId).toBe('sess-demo-repo')
    expect(useAppStore.getState().draftsBySession[firstId]).toBe('unsent draft in welcome')

    // Inject stale delta targeting sess-welcome while activeSessionId is sess-demo-repo -> MUST be dropped
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: 'sess-welcome',
        turn_id: 'turn-stale',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'claude-code',
        model_id: 'claude-sonnet-4-5',
        seq: 1,
        timestamp_ms: Date.now(),
      })
    })
    expect(useAppStore.getState().liveTurns['sess-welcome']).toBeUndefined()

    // Inject live turn epoch 2 then an older epoch 1 delta on active session -> older epoch MUST be dropped
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: 'sess-demo-repo',
        turn_id: 'turn-live',
        bot_id: 'bot-architect',
        attempt_epoch: 2,
        backend_id: 'claude-code',
        model_id: 'claude-sonnet-4-5',
        seq: 10,
        timestamp_ms: Date.now(),
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'text_delta',
        session_id: 'sess-demo-repo',
        turn_id: 'turn-live',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 11,
        delta: 'SHOULD_BE_DROPPED',
      })
    })
    expect(useAppStore.getState().liveTurns['sess-demo-repo']?.text).toBe('')
  })
})

describe('View 2: AI Compose, Fallback Alt+↑/↓ + aria-live & 5s Memory Toast Undo', () => {
  it('streams AI compose draft, confirms 1-click into View 1, reorders fallback via Alt+↓ with aria-live, and undoes memory delete', async () => {
    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setActiveView('bots')
    })

    // Strictly 3 flat cards in Bot detail
    expect(el.querySelectorAll('[data-bot-card]').length).toBe(3)

    // Keyboard Alt+ArrowDown reorder on slot 0 -> moves claude-code to position 2 & announces via aria-live="polite"
    const slot0 = el.querySelector<HTMLElement>('[data-fallback-slot="0"]')!
    expect(slot0.getAttribute('data-slot-backend')).toBe('claude-code')
    await act(async () => {
      slot0.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', altKey: true, bubbles: true }))
    })
    await flush()

    const reorderedSlot0 = el.querySelector<HTMLElement>('[data-fallback-slot="0"]')!
    expect(reorderedSlot0.getAttribute('data-slot-backend')).toBe('codex-acp')
    const liveRegion = el.querySelector('[data-fallback-live]')!
    expect(liveRegion.getAttribute('aria-live')).toBe('polite')
    expect(liveRegion.textContent).toContain('2')

    // Delete a memory entry -> disappears + 5s Toast Undo restores it
    const memBefore = useAppStore.getState().memories.find((m) => m.memory_id === 'mem-ws-1')
    expect(memBefore).toBeDefined()
    const delBtn = el.querySelector<HTMLButtonElement>('[data-delete-memory="mem-ws-1"]')!
    await act(async () => {
      delBtn.click()
    })
    await flush()
    expect(useAppStore.getState().memories.some((m) => m.memory_id === 'mem-ws-1')).toBe(false)

    const undoToast = useAppStore.getState().toasts.find((x) => x.icon === 'undo')
    expect(undoToast).toBeDefined()
    expect(undoToast?.durationMs).toBe(5000)
    await act(async () => {
      await undoToast!.action!.run()
    })
    expect(useAppStore.getState().memories.some((m) => m.memory_id === 'mem-ws-1')).toBe(true)

    // AI one-sentence compose -> draft ready -> 1-click Confirm & Start Chat jumps to View 1
    await act(async () => {
      await useAppStore.getState().startComposeDraft('Build a Rust security reviewer bot')
    })
    await flush()
    expect(el.querySelector('[data-slot="compose-draft-card"]')).not.toBeNull()

    const confirmBtn = el.querySelector<HTMLButtonElement>('[data-compose-confirm]')!
    await act(async () => {
      confirmBtn.click()
    })
    await flush()
    expect(useAppStore.getState().activeView).toBe('chat')
  })
})

describe('View 3: D09 Orthogonal Probe, ~ Estimates, Session Jump & CSV/JSON Export', () => {
  it('renders 4 primary states + ambiguous/blocked/unknown sub-badges, ~ on estimates, jumps to View 1, and exports CSV & JSON', async () => {
    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setActiveView('usage')
    })

    // 4 primary states + fine-grained sub-badges
    expect(el.querySelector('[data-primary-state="ready"]')).not.toBeNull()
    expect(el.querySelector('[data-primary-state="unauthenticated"]')).not.toBeNull()
    expect(el.querySelector('[data-primary-state="not_installed"]')).not.toBeNull()
    expect(el.querySelector('[data-primary-state="quota_exhausted"]')).not.toBeNull()
    expect(el.querySelector('[data-sub-badge="ambiguous_binary"]')).not.toBeNull()
    expect(el.querySelector('[data-sub-badge="blocked_signature"]')).not.toBeNull()
    expect(el.querySelector('[data-sub-badge="auth_unknown"]')).not.toBeNull()
    expect(el.querySelector('[data-protocol-unknown]')).not.toBeNull()

    // Estimated cost KPI & estimated attribution row must display `~`
    expect(el.querySelector('[data-kpi-cost]')!.textContent).toContain('~')
    const estRow = el.querySelector('[data-source="estimated"]')!
    expect(estRow.textContent).toContain('~')

    // Switch attribution dimension to session_workspace and click session row -> jumps to View 1
    await act(async () => {
      await useAppStore.getState().setUsageDimension('session_workspace')
    })
    const jumpBtn = el.querySelector<HTMLButtonElement>('[data-jump-session="sess-demo-repo"]')!
    expect(jumpBtn).not.toBeNull()
    await act(async () => {
      jumpBtn.click()
    })
    await flush()
    expect(useAppStore.getState().activeView).toBe('chat')
    expect(useAppStore.getState().activeSessionId).toBe('sess-demo-repo')

    // Back to View 3 to verify CSV & JSON exports
    await act(async () => {
      useAppStore.getState().setActiveView('usage')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-export-csv]')!.click()
    })
    expect(useAppStore.getState().lastExport?.format).toBe('csv')
    expect(useAppStore.getState().lastExport?.content).toContain('sess-demo-repo')

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-export-json]')!.click()
    })
    expect(useAppStore.getState().lastExport?.format).toBe('json')
    expect(() => JSON.parse(useAppStore.getState().lastExport!.content)).not.toThrow()
  })
})

describe('View 4: Browser Annotate (UntrustedWebContent), DevTools & Fail-Closed CUA Stop', () => {
  it('inserts UntrustedWebContent annotation into composer without auto-sending, and opens DevTools drawer', async () => {
    const el = await mountApp()
    const sendSpy = vi.spyOn(demo, 'command')

    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
      useAppStore.getState().setBrowserAnnotateMode(true)
    })

    // Click preview element and insert into composer
    const previewEl = el.querySelector<HTMLButtonElement>('[data-preview-element="checkout-btn"]')!
    await act(async () => {
      previewEl.click()
    })
    const insertBtn = el.querySelector<HTMLButtonElement>('[data-annotate-insert]')!
    await act(async () => {
      insertBtn.click()
    })

    // Verify UntrustedWebContent card appears in View 1 composer and NO send_message command was issued!
    const untrustedCard = el.querySelector('[data-slot="untrusted-element-card"]')!
    expect(untrustedCard).not.toBeNull()
    expect(untrustedCard.getAttribute('data-trust')).toBe('untrusted_web_content')
    expect(untrustedCard.textContent).toContain('UntrustedWebContent')
    expect(sendSpy.mock.calls.some(([arg]) => arg.op === 'send_message')).toBe(false)

    // Toggle DevTools drawer and click Send to Agent -> still MUST NOT auto-send
    await act(async () => {
      useAppStore.getState().toggleBrowserDevTools()
    })
    expect(el.querySelector('[data-slot="browser-devtools"]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-devtools-send="c1"]')!.click()
    })
    expect(sendSpy.mock.calls.some(([arg]) => arg.op === 'send_message')).toBe(false)
  })

  it('freezes CUA via global shift+mod+. from inside composer input, and fails closed when emergency stop is rejected', async () => {
    // Part A: successful freeze from inside focused textarea
    const el = await mountApp()
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')

    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    textarea.focus()
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: '.', code: 'Period', ctrlKey: true, shiftKey: true }))
    })
    await flush()
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('paused_for_decision')
    expect(el.querySelector('[data-cua-live]')!.getAttribute('aria-live')).toBe('assertive')

    // Clean unmount before Part B
    await act(async () => root?.unmount())
    root = null
    host?.remove()
    host = null

    // Part B: Fail-Closed when emergency_stop_cua is rejected -> MUST NOT optimistically show paused/aborted
    const el2 = await mountApp({
      rejectEmergencyStop: {
        code: 'cua_unsupported',
        message: 'CUA emergency stop rejected: backend not ready',
        retryable: false,
        recovery_action: { kind: 'none' },
      },
    })
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: '.', code: 'Period', ctrlKey: true, shiftKey: true }))
    })
    await flush()

    // State remains running_background (NEVER optimistically paused/aborted), error + assertive live region shown
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')
    expect(el2.querySelector('[data-cua-state="running_background"]')).not.toBeNull()
    expect(el2.querySelector('[data-cua-error]')).not.toBeNull()
    expect(el2.querySelector('[data-cua-live]')!.textContent).toContain('rejected')
  })
})
