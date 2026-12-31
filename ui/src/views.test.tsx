// Behavioral tests across Views 1-4:
// - View 1: Zero-popup cold start, starter chips, IME guard, 3-tier streaming, fallback trace, session switch race isolation
// - View 2: AI compose bar -> editable draft -> 1-click create & chat, Alt+↑/↓ fallback reorder + aria-live, 5s memory Toast Undo
// - View 3: D09 3-axis projection + ambiguous/blocked/unknown badges, ~ on estimated values, session row -> View 1 jump, CSV/JSON export
// - View 4: Element annotate -> UntrustedWebContent card in composer (never auto-sent), DevTools drawer, shift+mod+. CUA stop & fail-closed rejection
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { App } from '@/App'
import { MarkdownBody } from '@/components/MarkdownBody'
import { ToastHost } from '@/components/ToastHost'
import { ToastPill } from '@/components/ui/sonner'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport, formatDraftTitle } from '@/transport/demoTransport'
import { ProtocolErrorException, type HexClient } from '@/transport/client'
import type { SkillManifestSummary } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  browserPhysicalPixels,
  clampBrowserViewport,
  DEFAULT_BROWSER_VIEWPORT,
  mapOverlayClickToCssPixel,
  mapOverlayClickToImagePoint,
  MAX_BROWSER_PHYSICAL_PIXELS,
} from '@/lib/browserViewport'
import { SUPPORTED_LANGS, tokenizeCode } from '@/lib/codeHighlight'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  makeDemoWorkspaceFromPath,
  readableWorkspaceDisplayName,
  readableWorkspaceName,
  SHA256_HEX_RE,
  WORKSPACE_SCOPE_ID_RE,
} from '@/lib/workspaceScope'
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
  // Close any open Radix modals before unmounting so DismissableLayer / body state cleans up cleanly.
  await act(async () => {
    useAppStore.setState({ settingsOpen: false, commandPaletteOpen: false })
  })
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  if (host) {
    host.remove()
    host = null
  }
  document.body.innerHTML = ''
  document.body.style.pointerEvents = ''
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    confirmReq: null,
    sidecarOpen: false,
    browserDevToolsOpen: false,
    browserAnnotateMode: false,
    commandPaletteOpen: false,
    settingsOpen: false,
    settingsActiveTab: 'diagnostics',
    sidebarCollapsed: false,
    hostAlert: null,
    lastCuaStopAck: null,
    lastCuaStopSource: null,
    activeView: 'chat',
    sidecarTab: 'browser',
    ptyDrawerOpen: false,
    ptySession: null,
    ptyChunks: [],
    ptyOscEvents: [],
    ptyBackpressure: null,
    ptyExited: null,
    pendingHookPlan: null,
    worktreeReclaimNotice: null,
    workspacePopoverRequestSeq: 0,
    recoveryQueue: null,
  })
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
      await useAppStore.getState().selectSession('sess-demo-repo')
      useAppStore.getState().setActiveView('bots')
    })

    // P0-4: Bot detail uses 5 horizontal Segmented tabs (soul | chain | capabilities | lookaround | memory)
    expect(el.querySelectorAll('[data-bot-tab]').length).toBe(5)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="chain"]')!.click()
    })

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

    // Switch to Memory tab & delete a memory entry -> disappears + 5s Toast Undo restores it
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="memory"]')!.click()
    })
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

    // P0-3: Switch to Engines tab to inspect 4 primary states + collapsible Diagnostics
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-engines-subtab="engines"]')!.click()
    })
    expect(el.querySelector('[data-primary-state="ready"]')).not.toBeNull()
    expect(el.querySelector('[data-primary-state="unauthenticated"]')).not.toBeNull()
    expect(el.querySelector('[data-primary-state="not_installed"]')).not.toBeNull()
    expect(el.querySelector('[data-primary-state="quota_exhausted"]')).not.toBeNull()
    for (const trig of el.querySelectorAll<HTMLButtonElement>('[data-engine-diagnostics-trigger]')) {
      await act(async () => {
        trig.click()
      })
    }
    expect(el.querySelector('[data-sub-badge="ambiguous_binary"]')).not.toBeNull()
    expect(el.querySelector('[data-sub-badge="blocked_signature"]')).not.toBeNull()
    expect(el.querySelector('[data-sub-badge="auth_unknown"]')).not.toBeNull()
    expect(el.querySelector('[data-protocol-unknown]')).not.toBeNull()

    // Switch back to Usage Analytics tab for KPIs & attribution
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-engines-subtab="usage"]')!.click()
    })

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

    // Verify web quote card appears in View 1 composer with calm plain-language label (W1-UX-POLISH P0-5:
    // raw "UntrustedWebContent" replaced by localized "Web quote (reference only)") while preserving
    // data-trust="untrusted_web_content" and guaranteeing NO send_message command was issued!
    const untrustedCard = el.querySelector('[data-slot="untrusted-element-card"]')!
    expect(untrustedCard).not.toBeNull()
    expect(untrustedCard.getAttribute('data-trust')).toBe('untrusted_web_content')
    expect(untrustedCard.textContent).toContain('Web quote (reference only)')
    expect(untrustedCard.textContent).not.toContain('UntrustedWebContent')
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

  it('displays all four CuaEmergencyStopAck outcomes (draining, stopped, quarantined, rejected) with scope and affected count in CuaStatusCapsule & BrowserCuaSidecar', async () => {
    // Behavior change from W1-UX-POLISH P1-4: when sidecar is open, the sidecar top bar exclusively
    // hosts CUA status/controls (hiding the duplicate main-area floating CuaStatusCapsule).
    // Verify sidecar exclusive host when open AND main-area capsule when closed.
    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
    })

    // 1. Draining: NEVER marks paused/aborted; only sidecar renders CUA chrome while open
    demo.emergencyStopAckOverride = {
      outcome: 'draining',
      scope: 'local_cua_and_browser_write_leases',
      affected_run_count: 2,
      frozen_within_ms: 18,
      state: 'running_background',
      cleanup: 'unknown',
      reason: 'Draining browser write leases',
    }
    await act(async () => {
      await useAppStore.getState().emergencyStopCua()
    })
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')
    expect(el.querySelector('[data-slot="cua-capsule"]')).toBeNull()
    expect(el.querySelectorAll('[data-slot="cua-stop-ack"][data-cua-stop-outcome="draining"]')).toHaveLength(1)
    expect(el.querySelector('[data-slot="sidecar-cua-bar"] [data-cua-stop-affected-label]')!.textContent).toContain('2')

    // 2. Quarantined: NEVER marks ordinary paused
    demo.emergencyStopAckOverride = {
      outcome: 'quarantined',
      scope: 'local_cua_and_browser_write_leases',
      affected_run_count: 1,
      frozen_within_ms: 35,
      state: 'running_background',
      cleanup: 'partial',
      reason: 'Subprocess cleanup incomplete',
    }
    await act(async () => {
      await useAppStore.getState().emergencyStopCua()
    })
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')
    expect(el.querySelector('[data-sidecar-cua-state="paused_for_decision"]')).toBeNull()
    expect(el.querySelectorAll('[data-slot="cua-stop-ack"][data-cua-stop-outcome="quarantined"]')).toHaveLength(1)
    expect(el.querySelector('[data-slot="sidecar-cua-bar"] [data-cua-stop-reason]')!.textContent).toContain('Subprocess cleanup incomplete')

    // 3. Rejected: strictly fail-closed keeps running_background + InlineError + assertive live
    demo.emergencyStopAckOverride = {
      outcome: 'rejected',
      scope: 'session_only',
      affected_run_count: 0,
      frozen_within_ms: 0,
      state: 'running_background',
      cleanup: 'unknown',
      reason: 'Policy denied emergency stop',
    }
    await act(async () => {
      await useAppStore.getState().emergencyStopCua()
    })
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('running_background')
    expect(el.querySelectorAll('[data-slot="cua-stop-ack"][data-cua-stop-outcome="rejected"]')).toHaveLength(1)
    expect(el.querySelector('[data-sidecar-cua-error]')).not.toBeNull()
    expect(el.querySelector('[data-cua-live]')!.textContent).toContain('Policy denied emergency stop')

    // Closing sidecar hands CUA chrome cleanly back to the main-area floating CuaStatusCapsule
    await act(async () => {
      useAppStore.getState().setSidecarOpen(false)
    })
    expect(el.querySelector('[data-slot="cua-capsule"]')).not.toBeNull()
    expect(el.querySelector('[data-cua-error]')).not.toBeNull()

    // 4. Stopped: ONLY state that transitions to paused_for_decision
    demo.emergencyStopAckOverride = {
      outcome: 'stopped',
      scope: 'session_only',
      affected_run_count: 1,
      frozen_within_ms: 21,
      state: 'paused_for_decision',
      cleanup: 'confirmed',
      reason: null,
    }
    await act(async () => {
      await useAppStore.getState().emergencyStopCua()
    })
    expect(useAppStore.getState().cuaSnapshot?.state).toBe('paused_for_decision')
    expect(el.querySelector('[data-cua-state="paused_for_decision"]')).not.toBeNull()
    expect(el.querySelectorAll('[data-slot="cua-stop-ack"][data-cua-stop-outcome="stopped"]')).toHaveLength(1)

    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
    })
    expect(el.querySelector('[data-slot="cua-capsule"]')).toBeNull()
    expect(el.querySelector('[data-slot="sidecar-cua-bar"] [data-cua-stop-scope-label]')!.textContent).toContain('Current session only')
  })
})

describe('D20 Global Settings Debug Logging UI, WorkspaceScope Format & /demo 429 Drill', () => {
  it('hot-toggles debug logging with bottom-left badge, clears per-workspace/all using workspace_scope_id, and exports redacted bundle with Toast path', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')

    // Initially debug logging is off -> bottom-left indicator MUST NOT exist
    expect(el.querySelector('[data-slot="debug-log-indicator"]')).toBeNull()

    // Collapse sidebar to 56px rail -> Settings accessible via ··· quick menu (P0-5)
    await act(async () => {
      useAppStore.getState().setSidebarCollapsed(true)
    })
    const quickMenuBtn = el.querySelector<HTMLButtonElement>('[data-quick-menu-btn]')!
    expect(quickMenuBtn).not.toBeNull()
    await act(async () => {
      quickMenuBtn.click()
    })
    const settingsBtn = document.querySelector<HTMLButtonElement>('[data-open-settings-btn]')!
    expect(settingsBtn).not.toBeNull()

    // Open Global Settings dialog & switch to standalone Diagnostics tab (P0-7)
    await act(async () => {
      settingsBtn.click()
    })
    await flush()

    const dialog = document.querySelector('[data-slot="global-settings-dialog"]')!
    expect(dialog).not.toBeNull()
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-settings-tab="diagnostics"]')!.click()
    })
    await flush()
    expect(dialog.querySelector('[data-debug-total-usage]')!.textContent).toContain('50 MB')

    // Verbatim workspace names must be displayed without translation
    const wsNames = [...dialog.querySelectorAll('[data-debug-workspace-name]')].map((n) => n.textContent)
    expect(wsNames).toContain('hexagon-app')
    expect(wsNames).toContain('billing-service')

    // Hot-toggle debug logging ON -> restrained bottom-left indicator appears!
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-debug-log-switch]')!.click()
    })
    await flush()
    expect(useAppStore.getState().debugLogStatus?.enabled).toBe(true)
    expect(el.querySelector('[data-slot="debug-log-indicator"]')).not.toBeNull()

    // Toggle OFF -> indicator disappears; toggle back ON
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-debug-log-switch]')!.click()
    })
    await flush()
    expect(useAppStore.getState().debugLogStatus?.enabled).toBe(false)
    expect(el.querySelector('[data-slot="debug-log-indicator"]')).toBeNull()

    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-debug-log-switch]')!.click()
    })
    await flush()
    expect(el.querySelector('[data-slot="debug-log-indicator"]')).not.toBeNull()

    // Per-workspace clear passes exact workspace_scope_id matching ^(git|dir)-[0-9a-f]{64}$ (never raw path)
    const firstScopeId = useAppStore.getState().debugLogStatus!.workspaces[0].workspace_scope_id
    expect(WORKSPACE_SCOPE_ID_RE.test(firstScopeId)).toBe(true)
    const clearWsBtn = dialog.querySelector<HTMLButtonElement>(`[data-debug-clear-workspace="${firstScopeId}"]`)!
    await act(async () => {
      clearWsBtn.click()
    })
    await flush()
    expect(cmdSpy).toHaveBeenCalledWith({ op: 'clear_debug_logs', workspace_scope_id: firstScopeId })
    expect(useAppStore.getState().debugLogStatus!.workspaces.some((w) => w.workspace_scope_id === firstScopeId)).toBe(false)

    // Export redacted diagnostic bundle -> Toast shows archive_path & explicit redacted marker
    const exportAllBtn = dialog.querySelector<HTMLButtonElement>('[data-debug-export-all]')!
    await act(async () => {
      exportAllBtn.click()
    })
    await flush()
    expect(cmdSpy).toHaveBeenCalledWith({ op: 'export_debug_bundle', workspace_scope_id: null })
    const exportToast = useAppStore.getState().toasts.find((t) => t.text.includes('/tmp/hexagon-debug-'))
    expect(exportToast).toBeDefined()
    expect(exportToast!.text.toLowerCase()).toContain('redacted')
    expect(dialog.querySelector('[data-slot="debug-last-export"]')).not.toBeNull()

    // Clear all logs with inline safety confirmation
    const clearAllBtn = dialog.querySelector<HTMLButtonElement>('[data-debug-clear-all]')!
    await act(async () => {
      clearAllBtn.click()
    })
    const confirmClearAllBtn = dialog.querySelector<HTMLButtonElement>('[data-debug-clear-all-confirm]')!
    await act(async () => {
      confirmClearAllBtn.click()
    })
    await flush()
    expect(cmdSpy).toHaveBeenCalledWith({ op: 'clear_debug_logs', workspace_scope_id: null })
    expect(useAppStore.getState().debugLogStatus?.total_bytes).toBe(0)
    expect(dialog.querySelector('[data-debug-total-usage]')!.textContent).toContain('0 B / 50 MB')
  })

  it('validates git-/dir- WorkspaceScope format, runs /demo 429 first-Bot fallback drill, simulates resync/epoch, and never sends ack_cua_shortcut_ready', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')

    // Verify DemoTransport & makeDemoWorkspaceFromPath strictly produce ^(git|dir)-[0-9a-f]{64}$ (zero ws_*)
    const gitScope = makeDemoWorkspaceFromPath('/Users/dev/hexagon-repo')
    const dirScope = makeDemoWorkspaceFromPath('/Users/dev/notes-folder')
    expect(gitScope.kind).toBe('git_repo')
    if (gitScope.kind === 'git_repo') {
      expect(WORKSPACE_SCOPE_ID_RE.test(gitScope.scope_id)).toBe(true)
      expect(SHA256_HEX_RE.test(gitScope.common_dir_hash)).toBe(true)
      expect(gitScope.scope_id).toBe(`git-${gitScope.common_dir_hash}`)
    }
    expect(dirScope.kind).toBe('directory')
    if (dirScope.kind === 'directory') {
      expect(WORKSPACE_SCOPE_ID_RE.test(dirScope.scope_id)).toBe(true)
      expect(SHA256_HEX_RE.test(dirScope.dir_hash)).toBe(true)
      expect(dirScope.scope_id).toBe(`dir-${dirScope.dir_hash}`)
    }
    for (const s of useAppStore.getState().sessions) {
      if (s.workspace.kind !== 'unbound') {
        expect(WORKSPACE_SCOPE_ID_RE.test(s.workspace.scope_id)).toBe(true)
      }
    }

    // Send verbatim `/demo 429` -> triggers first Bot's 429 rate_limited fallback trace
    const sid = useAppStore.getState().activeSessionId!
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, '/demo 429')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-send-btn]')!.click()
    })
    await flush()

    expect(
      cmdSpy.mock.calls.some(([arg]) => arg.op === 'send_message' && arg.text === '/demo 429'),
    ).toBe(true)
    expect(el.querySelector('[data-slot="switchover-trace"]')).not.toBeNull()

    // Exercise DemoTransport resync & daemon_instance_epoch change
    await act(async () => {
      await demo.simulateResyncRequired({ reason: 'demo_lag', currentHeadSeq: 99 })
      await demo.simulateDaemonEpochChange(5)
    })
    expect(useAppStore.getState().daemonInstanceEpoch).toBe(5)

    // Frontend MUST NEVER dispatch ack_cua_shortcut_ready
    expect(cmdSpy.mock.calls.some(([arg]) => arg.op === 'ack_cua_shortcut_ready')).toBe(false)
  })
})

describe('W1W-SCOPE & W1W-RECHECK Regressions: CancelComposerDraft, Zero-Slot Rationale, EnginesGuide, Override Lifecycle & Idle CUA', () => {
  it('handles CancelComposerDraft idempotently in both command/stream arrival orders, blocks late draft resurrection, and renders user_cancelled neutrally', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      useAppStore.getState().setActiveView('bots')
    })

    // Order A: stream draft_failed(user_cancelled) arrives BEFORE command ack (in-flight draft)
    demo.composeDraftManualMode = true
    demo.cancelDraftEmitOrder = 'before_ack'
    await act(async () => {
      await useAppStore.getState().startComposeDraft('Draft A in-flight')
    })
    const draftIdA = useAppStore.getState().composeDraftId!
    expect(draftIdA).toBeTruthy()
    expect(el.querySelector('[data-compose-cancel-bar]')).not.toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-cancel-bar]')!.click()
    })
    await flush()
    expect(cmdSpy).toHaveBeenCalledWith({ op: 'cancel_composer_draft', draft_id: draftIdA })
    expect(useAppStore.getState().composeDraft).toBeNull()
    expect(useAppStore.getState().composeError).toBeNull()
    expect(useAppStore.getState().composeCancelled).toBe(true)
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
    expect(el.querySelector('[data-slot="compose-error"]')).toBeNull()
    expect(el.querySelector('[data-slot="compose-cancelled-notice"]')).not.toBeNull()

    // Order B: command ack arrives FIRST, then late draft_failed(user_cancelled) AND late draft_delta/draft_ready arrive AFTER (ready awaiting-confirmation draft)
    demo.composeDraftManualMode = false
    demo.cancelDraftEmitOrder = 'after_ack'
    await act(async () => {
      await useAppStore.getState().startComposeDraft('Draft B ready to confirm')
    })
    await flush()
    const readyDraftB = useAppStore.getState().composeDraft!
    expect(readyDraftB.complete).toBe(true)
    expect(el.querySelector('[data-compose-cancel]')).not.toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-cancel]')!.click()
    })
    await flush()
    expect(cmdSpy).toHaveBeenCalledWith({ op: 'cancel_composer_draft', draft_id: readyDraftB.draft_id })
    expect(useAppStore.getState().composeDraft).toBeNull()
    expect(useAppStore.getState().composeError).toBeNull()
    expect(useAppStore.getState().composeCancelled).toBe(true)

    // Monotonic anti-resurrection fence: late draft_delta & draft_ready MUST NOT resurrect cancelled draft!
    await act(async () => {
      demo.emitTestEvent('compose_draft', {
        channel: 'compose_draft',
        event: { kind: 'draft_delta', draft_id: readyDraftB.draft_id, seq: 99, partial: { ...readyDraftB, complete: false } },
      })
      demo.emitTestEvent('compose_draft', {
        channel: 'compose_draft',
        event: { kind: 'draft_ready', draft_id: readyDraftB.draft_id, seq: 100, draft: readyDraftB },
      })
    })
    expect(useAppStore.getState().composeDraft).toBeNull()
    expect(useAppStore.getState().composeError).toBeNull()
    expect(el.querySelector('[data-slot="compose-draft-card"]')).toBeNull()

    // Honest failure when cancel_composer_draft fails with a real error
    demo.rejectCancelComposeDraft = {
      code: 'backend_unavailable',
      message: 'Cancel command rejected by daemon',
      retryable: true,
      recovery_action: { kind: 'retry' },
    }
    await act(async () => {
      await useAppStore.getState().startComposeDraft('Draft C cancel failure')
    })
    await flush()
    expect(useAppStore.getState().composeDraft).not.toBeNull()
    await act(async () => {
      const ok = await useAppStore.getState().cancelComposeDraft()
      expect(ok).toBe(false)
    })
    expect(useAppStore.getState().composeError?.code).toBe('backend_unavailable')
    expect(el.querySelector('[data-slot="compose-error"]')).not.toBeNull()
  })

  it('supports ready_backend_count === 0 drafts (preview, edit, confirm, cancel), renders rationale verbatim, and never infers provenance or billing badges', async () => {
    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setActiveView('bots')
    })

    const zeroSlotDraft = {
      draft_id: 'draft-zero-1',
      kind: 'bot' as const,
      bots: [
        {
          temp_id: 'tmp-z-1',
          display_name: 'Offline Helper',
          color_token: 'c2',
          soul_markdown: '# Offline Helper\n\nInitial soul.',
          recommended_slots: [],
          tool_permissions: { kind: 'read_only' as const },
        },
      ],
      group: null,
      rationale: 'Offline template · no model connected',
      ready_backend_count: 0,
      complete: true,
    }

    await act(async () => {
      useAppStore.setState({
        composeDraft: zeroSlotDraft,
        composeDraftId: zeroSlotDraft.draft_id,
        composeLoading: false,
        composeError: null,
      })
    })

    // Renders candidate slot count (0) and verbatim rationale without guessing provenance/billing
    const badge = el.querySelector('[data-compose-ready-count="0"]')!
    expect(badge).not.toBeNull()
    expect(badge.textContent).toContain('0')
    expect(badge.textContent!.toLowerCase()).not.toContain('billed')
    expect(badge.textContent!.toLowerCase()).not.toContain('offline template')
    expect(el.querySelector('[data-compose-rationale]')!.textContent).toBe('Offline template · no model connected')

    // User can edit display name and confirm without blocking or errors
    const nameInput = el.querySelector<HTMLInputElement>('[data-compose-draft-name]')!
    expect(nameInput.value).toBe('Offline Helper')
    await act(async () => {
      useAppStore.getState().updateComposeDraft({
        ...zeroSlotDraft,
        bots: [{ ...zeroSlotDraft.bots[0], display_name: 'Edited Zero-Slot Bot' }],
      })
    })
    const confirmBtn = el.querySelector<HTMLButtonElement>('[data-compose-confirm]')!
    expect(confirmBtn.disabled).toBe(false)
    await act(async () => {
      confirmBtn.click()
    })
    await flush()
    expect(useAppStore.getState().bots.some((b) => b.display_name === 'Edited Zero-Slot Bot')).toBe(true)
    expect(useAppStore.getState().activeView).toBe('chat')

    // Zero-slot draft can also be cancelled cleanly
    await act(async () => {
      useAppStore.getState().setActiveView('bots')
      useAppStore.setState({
        composeDraft: { ...zeroSlotDraft, draft_id: 'draft-zero-2' },
        composeDraftId: 'draft-zero-2',
      })
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-cancel]')!.click()
    })
    await flush()
    expect(useAppStore.getState().composeDraft).toBeNull()
    expect(useAppStore.getState().composeError).toBeNull()
  })

  it('EnginesUsageView never forges placeholder handles and never shows success toast or clears inputs when guide/bind fails (W1W-RECHECK Defect 1)', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      useAppStore.getState().setActiveView('usage')
    })

    // Open guide dialog for codex-acp (switch to Engines tab under P0-3)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-engines-subtab="engines"]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-open-guide-btn="codex-acp"]')!.click()
    })
    const dialog = document.querySelector('[data-slot="engine-guide-dialog"]')!
    expect(dialog).not.toBeNull()

    // 1. Expand advanced options (CLI/ACP hides Keychain credential inputs behind advanced disclosure by default),
    //    then verify guideBackend failure MUST NOT emit success toast or close dialog, MUST render InlineError.
    expect(dialog.querySelector('[data-guide-credential-handle]')).toBeNull()
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-guide-advanced-toggle]')!.click()
    })
    demo.rejectGuideBackend = {
      code: 'unsupported',
      message: 'OpenKeychainPrompt is unsupported on this daemon',
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-guide-keychain-btn]')!.click()
    })
    await flush()
    expect(document.querySelector('[data-slot="engine-guide-dialog"]')).not.toBeNull()
    expect(document.querySelector('[data-slot="engine-guide-error"]')!.textContent).toContain('unsupported')
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'ok')).toBe(false)

    // 2. BindBackendCredential failure -> submits exact user-entered opaque handle & fingerprint (zero forged kc_*),
    //    preserves inputs on failure, keeps dialog open, NEVER emits success toast!
    demo.rejectBindCredential = {
      code: 'validation_failed',
      message: 'Enrollment reference mismatch',
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    const handleInput = dialog.querySelector<HTMLInputElement>('[data-guide-credential-handle]')!
    const fpInput = dialog.querySelector<HTMLInputElement>('[data-guide-credential-fingerprint]')!
    const nativeInputSetter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')!.set!
    await act(async () => {
      nativeInputSetter.call(handleInput, 'enr_opaque_ref_77')
      handleInput.dispatchEvent(new Event('input', { bubbles: true }))
      nativeInputSetter.call(fpInput, 'fp:9a8b...12cd')
      fpInput.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-guide-credential-submit]')!.click()
    })
    await flush()

    expect(cmdSpy).toHaveBeenCalledWith({
      op: 'bind_backend_credential',
      backend_id: 'codex-acp',
      credential_handle_id: 'enr_opaque_ref_77',
      redacted_fingerprint: 'fp:9a8b...12cd',
    })
    expect(document.querySelector('[data-slot="engine-guide-dialog"]')).not.toBeNull()
    expect(document.querySelector('[data-slot="engine-guide-error"]')!.textContent).toContain('Enrollment reference mismatch')
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'ok')).toBe(false)
    // Inputs MUST NOT have been optimistically wiped on failure!
    expect(handleInput.value).toBe('enr_opaque_ref_77')
    expect(fpInput.value).toBe('fp:9a8b...12cd')

    // 3. Clearing rejection and submitting succeeds honestly
    demo.rejectBindCredential = null
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-guide-credential-submit]')!.click()
    })
    await flush()
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'ok')).toBe(true)
    expect(document.querySelector('[data-slot="engine-guide-dialog"]')).toBeNull()
  })

  it('clears invalidated session overrides on FallbackChain edits/deletes/bot chain switch and immediately after single-turn sendMessage (W1W-RECHECK Defect 2)', async () => {
    await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')
    const sid = useAppStore.getState().activeSessionId!
    expect(sid).toBe('sess-welcome')

    // 1. Set override matching slot 1 (codex-acp / gpt-5-codex) in chain-primary
    await act(async () => {
      useAppStore.getState().setSessionBackendOverride(sid, {
        backend_id: 'codex-acp',
        model_id: 'gpt-5-codex',
      })
    })
    expect(useAppStore.getState().overrideBackendBySession[sid]).toEqual({
      backend_id: 'codex-acp',
      model_id: 'gpt-5-codex',
    })

    // 2. Pure reorder of chain-primary keeps valid override intact
    const chain = useAppStore.getState().fallbackChains.find((c) => c.chain_id === 'chain-primary')!
    await act(async () => {
      await useAppStore.getState().saveFallbackChain(chain.chain_id, chain.name, chain.shared, [
        chain.slots[1],
        chain.slots[0],
        chain.slots[2],
      ])
    })
    expect(useAppStore.getState().overrideBackendBySession[sid]).toEqual({
      backend_id: 'codex-acp',
      model_id: 'gpt-5-codex',
    })

    // 3. Removing codex-acp from chain-primary immediately clears the invalidated override!
    await act(async () => {
      await useAppStore.getState().saveFallbackChain(chain.chain_id, chain.name, chain.shared, [chain.slots[0]])
    })
    expect(useAppStore.getState().overrideBackendBySession[sid]).toBeUndefined()

    // Re-adding codex-acp MUST NOT resurrect the previously cleared override!
    await act(async () => {
      await useAppStore.getState().saveFallbackChain(chain.chain_id, chain.name, chain.shared, [
        chain.slots[0],
        chain.slots[1],
      ])
    })
    expect(useAppStore.getState().overrideBackendBySession[sid]).toBeUndefined()

    // 4. Switching bot's fallback chain to a chain lacking the override immediately clears it!
    await act(async () => {
      useAppStore.getState().setSessionBackendOverride(sid, {
        backend_id: 'claude-code',
        model_id: 'claude-sonnet-4-5',
      })
      await useAppStore.getState().updateBotFallbackChain('bot-architect', 'chain-review')
    })
    expect(useAppStore.getState().overrideBackendBySession[sid]).toBeUndefined()

    // 5. Deleting a chain immediately clears overrides bound to it
    await act(async () => {
      useAppStore.getState().setSessionBackendOverride(sid, {
        backend_id: 'codex-acp',
        model_id: 'gpt-5-codex',
      })
      await useAppStore.getState().deleteFallbackChain('chain-review')
    })
    expect(useAppStore.getState().overrideBackendBySession[sid]).toBeUndefined()

    // 6. Single-turn override is consumed on sendMessage #1 and immediately cleared before sendMessage #2!
    await act(async () => {
      useAppStore.getState().setSessionBackendOverride(sid, {
        backend_id: 'codex-acp',
        model_id: 'gpt-5-codex',
      })
      await useAppStore.getState().sendMessage(sid, 'first message with one-shot override')
    })
    expect(useAppStore.getState().overrideBackendBySession[sid]).toBeNull()

    await act(async () => {
      await useAppStore.getState().sendMessage(sid, 'second message must not inherit stale override')
    })
    await flush()

    const sendCalls = cmdSpy.mock.calls
      .map(([arg]) => arg)
      .filter((arg): arg is Extract<typeof arg, { op: 'send_message' }> => arg.op === 'send_message')
    expect(sendCalls).toHaveLength(2)
    expect(sendCalls[0].override_backend_id).toBe('codex-acp')
    expect(sendCalls[0].override_model_id).toBe('gpt-5-codex')
    expect(sendCalls[1].override_backend_id).toBeNull()
    expect(sendCalls[1].override_model_id).toBeNull()
  })

  it('handles DemoTransport idle CuaGlobalStatus zero-snapshot -> active -> idle lifecycle and demo pick/cancel/unbind workspace', async () => {
    const el = await mountApp({ initialCua: null })
    await flush()

    // Idle startup via CuaGlobalStatus zero-snapshot: capsule hidden, zero error
    expect(useAppStore.getState().cuaGlobalSnapshot?.active_run_count).toBe(0)
    expect(useAppStore.getState().cuaSnapshot).toBeNull()
    expect(el.querySelector('[data-slot="cua-capsule"]')).toBeNull()

    // Active CUA arrives -> capsule appears
    await act(async () => {
      demo.setCuaSnapshot({
        cua_run_id: 'cua-demo-live',
        session_id: 'sess-welcome',
        host_id: { kind: 'local_host' },
        target: { kind: 'builtin_browser', target_id: 'tab-2', url: 'http://localhost:1420/test' },
        state: 'running_background',
        status_summary: 'Checking demo page',
        decision_prompt: null,
        started_at_ms: 1000,
        updated_at_ms: 1100,
      })
    })
    expect(useAppStore.getState().cuaGlobalSnapshot?.active_run_count).toBe(1)
    expect(el.querySelector('[data-cua-state="running_background"]')).not.toBeNull()

    // Returns to idle -> zero-snapshot clears capsule cleanly
    await act(async () => {
      demo.setCuaSnapshot(null)
    })
    expect(useAppStore.getState().cuaGlobalSnapshot?.active_run_count).toBe(0)
    expect(el.querySelector('[data-slot="cua-capsule"]')).toBeNull()

    // Demo pickAndBindWorkspace: cancelled is silent; bound updates active session; unbindWorkspace removes & blocks D20
    demo.nextPickWorkspaceResult = { status: 'cancelled' }
    await act(async () => {
      const res = await useAppStore.getState().pickAndBindWorkspace('sess-welcome')
      expect(res?.status).toBe('cancelled')
    })
    expect(useAppStore.getState().toasts).toHaveLength(0)

    await act(async () => {
      const res = await useAppStore.getState().pickAndBindWorkspace('sess-welcome')
      expect(res?.status).toBe('bound')
    })
    const boundScope = useAppStore.getState().snapshots['sess-welcome']?.summary.workspace
    expect(boundScope?.kind).not.toBe('unbound')
    if (boundScope && boundScope.kind !== 'unbound') {
      await act(async () => {
        const ok = await useAppStore.getState().unbindWorkspace(boundScope.scope_id)
        expect(ok).toBe(true)
      })
      expect(useAppStore.getState().boundWorkspaces.some((w) => w.scope_id === boundScope.scope_id)).toBe(false)
      expect(useAppStore.getState().snapshots['sess-welcome']?.summary.workspace).toEqual({ kind: 'unbound' })
    }
  })
})

describe('W1-UX-POLISH (UX-AUDIT-DEMO 6 P0 + 5 P1 Behavioral Coverage)', () => {
  const setInputValue = (el: HTMLInputElement | HTMLTextAreaElement, value: string) => {
    const proto = el instanceof HTMLTextAreaElement ? window.HTMLTextAreaElement.prototype : window.HTMLInputElement.prototype
    const setter = Object.getOwnPropertyDescriptor(proto, 'value')!.set!
    setter.call(el, value)
    el.dispatchEvent(new Event('input', { bubbles: true }))
  }

  it('P0-1 & P0-6: auto-focuses composer on cold start and Cmd+N, adapts starters to unbound vs bound workspace, and shows floating scroll-to-bottom pill when detached', async () => {
    const el = await mountApp()
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    expect(document.activeElement).toBe(textarea)

    // Unbound workspace renders unbound starters
    const starterWrap = el.querySelector('[data-slot="starter-chips"]')!
    expect(starterWrap.getAttribute('data-starter-mode')).toBe('unbound')
    const unboundText = starterWrap.textContent ?? ''
    expect(unboundText).toContain('product spec')

    // Binding a workspace dynamically switches starters to codebase-aware prompts
    await act(async () => {
      const bound = makeDemoWorkspaceFromPath('/Users/demo/hexagon-repo')
      await useAppStore.getState().bindWorkspace(useAppStore.getState().activeSessionId!, bound)
    })
    // Create a fresh empty session on the bound workspace to verify bound cold-start starters
    const boundWs = useAppStore.getState().snapshots['sess-welcome']!.summary.workspace
    await act(async () => {
      await useAppStore.getState().createNewSession(undefined, boundWs, 'Bound Cold Start')
    })
    const boundStarters = el.querySelector('[data-slot="starter-chips"]')!
    expect(boundStarters.getAttribute('data-starter-mode')).toBe('bound')
    expect(boundStarters.textContent).toContain('latest changes')
    // Cmd+N / new session re-focuses composer textarea
    expect(document.activeElement).toBe(el.querySelector('[data-composer-input]'))

    // Switch to non-empty session and simulate user scrolling up >48px -> floating pill appears and never fights scrollbar
    await act(async () => {
      await useAppStore.getState().selectSession('sess-demo-repo')
    })
    const scroller = el.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!
    Object.defineProperty(scroller, 'scrollHeight', { value: 1200, configurable: true })
    Object.defineProperty(scroller, 'clientHeight', { value: 400, configurable: true })
    scroller.scrollTop = 200
    await act(async () => {
      scroller.dispatchEvent(new Event('scroll'))
    })
    const pill = el.querySelector<HTMLButtonElement>('[data-slot="scroll-to-bottom-pill"]')!
    expect(pill).not.toBeNull()
    await act(async () => {
      pill.click()
    })
    expect(scroller.scrollTop).toBe(1200)
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
  })

  it('P0-3: supports ↑/↓/Enter/Tab/Esc in @ and # popovers without submitting, guides unbound # to bind directory (zero DEMO_PATHS), and removes fake context % and duplicate bottom icons', async () => {
    const el = await mountApp()
    // D77-5: @ mentions are scoped strictly to active group members in group chat (or the active bot in direct chat);
    // open an unbound group session so multi-member ArrowDown/Enter @ navigation and unbound # path guide are both exercised.
    await act(async () => {
      await useAppStore.getState().createNewSession({ kind: 'group_chat', group_id: 'group-core' }, { kind: 'unbound' })
    })
    const cmdSpy = vi.spyOn(demo, 'command')
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!

    // Bottom composer bar has single + menu, zero duplicate loose icons, and zero fabricated context percentage
    const bottomBar = el.querySelector('[data-slot="composer-bottom-bar"]')!
    expect(bottomBar.textContent).not.toMatch(/Context \d+%/)
    expect(bottomBar.querySelectorAll('[data-slot="icon-button"]').length).toBe(1)

    // 1. Type "@" -> navigate with ArrowDown + insert with Enter WITHOUT sending message
    await act(async () => {
      setInputValue(textarea, 'Ask @')
    })
    expect(el.querySelector('[data-slot="mention-popover"]')).not.toBeNull()
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
    })
    const opts = el.querySelectorAll('[data-slot="mention-popover"] [role="option"]')
    expect(opts[1].getAttribute('aria-selected')).toBe('true')
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    expect(el.querySelector('[data-slot="mention-popover"]')).toBeNull()
    expect(textarea.value).toContain('@Builder ')
    expect(cmdSpy.mock.calls.some(([arg]) => arg.op === 'send_message')).toBe(false)

    // Switch back to the default unbound direct session for # unbound workspace checks
    await act(async () => {
      await useAppStore.getState().selectSession('sess-welcome')
    })

    // 2. Type "#" on unbound workspace -> zero hardcoded DEMO_PATHS, shows bind-directory guide; Esc closes ONLY popover without clearing draft
    await act(async () => {
      setInputValue(textarea, 'Check #')
    })
    const pathPop = el.querySelector('[data-slot="path-popover"]')!
    expect(pathPop).not.toBeNull()
    expect(pathPop.textContent).not.toContain('packages/protocol-ts/src/bindings.ts')
    expect(pathPop.querySelector('[data-path-bind-dir-btn]')).not.toBeNull()
    expect(pathPop.querySelector('[data-slot="path-demo-hint"]')).not.toBeNull()

    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    expect(el.querySelector('[data-slot="path-popover"]')).toBeNull()
    expect(textarea.value).toBe('Check #')

    // Re-open "#" and press Tab on unbound bind action -> triggers pickAndBindWorkspace without sending message
    await act(async () => {
      setInputValue(textarea, 'Check #foo')
    })
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }))
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([arg]) => arg.op === 'send_message')).toBe(false)
    expect(useAppStore.getState().snapshots['sess-welcome']?.summary.workspace.kind).not.toBe('unbound')
  })

  it('P0-4: switches Target in place on empty session preserving draft, labels new session on non-empty session, and selects concrete models in 1 step when idle vs 2 options only while streaming', async () => {
    const el = await mountApp()
    const initialCount = useAppStore.getState().sessions.length
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!

    // Type unsent draft on empty welcome session
    await act(async () => {
      setInputValue(textarea, 'Keep my unsent draft intact')
    })

    // Open Target capsule -> current Bot marked active, switch to Builder in place
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-target-capsule]')!.click()
    })
    const targetPop = document.querySelector('[data-slot="target-popover"]')!
    expect(targetPop.querySelector('[data-target-option-bot="bot-architect"]')?.getAttribute('data-target-active')).toBe('true')
    expect(targetPop.querySelector('[data-target-new-session]')).toBeNull()

    await act(async () => {
      targetPop.querySelector<HTMLButtonElement>('[data-target-option-bot="bot-coder"]')!.click()
    })
    await flush()
    expect(useAppStore.getState().sessions.length).toBe(initialCount)
    const activeId = useAppStore.getState().activeSessionId!
    expect(useAppStore.getState().snapshots[activeId]?.summary.target).toEqual({ kind: 'direct_bot', bot_id: 'bot-coder' })
    expect(useAppStore.getState().draftsBySession[activeId]).toBe('Keep my unsent draft intact')

    // On non-empty session, Target options explicitly indicate "New session"
    await act(async () => {
      await useAppStore.getState().selectSession('sess-demo-repo')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-target-capsule]')!.click()
    })
    expect(document.querySelector('[data-slot="target-popover"] [data-target-new-session]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-target-capsule]')!.click()
    })

    // Engine/Model capsule when idle: rapid adjacent transition from closing target-popover must NOT flash-close after FocusScope's setTimeout(0)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
    })
    await flush()
    const backendPop = document.querySelector('[data-slot="backend-popover"]')!
    expect(backendPop).not.toBeNull()
    expect(backendPop.querySelector('[data-midturn-switch-actions]')).toBeNull()
    const opusBtn = backendPop.querySelector<HTMLButtonElement>('[data-select-model="claude-code:claude-opus-4-1"]')!
    expect(opusBtn).not.toBeNull()
    await act(async () => {
      opusBtn.click()
    })
    expect(useAppStore.getState().overrideBackendBySession['sess-demo-repo']).toEqual({
      backend_id: 'claude-code',
      model_id: 'claude-opus-4-1',
    })

    // W32A direct + picker (no intermediate attach-popover); workspace capsule opens workspace-popover directly
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-composer-attach-btn]')!.click()
    })
    expect(document.querySelector('[data-slot="attach-popover"]')).toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-workspace-capsule]')!.click()
    })
    await flush()
    expect(document.querySelector('[data-slot="workspace-popover"]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-workspace-capsule]')!.click()
    })

    // While liveTurn is streaming, Engine/Model capsule reveals compact 2-option mid-turn switch choices
    // (D58 Contract §1.2: ensure codex-acp is marked ready before testing mid-turn switch to it)
    await act(async () => {
      useAppStore.setState((s) => ({
        backends: s.backends.map((b) =>
          b.backend_id === 'codex-acp'
            ? { ...b, ui_status: { primary: 'ready', sub_badges: [], cooling_down_until_ms: null } }
            : b,
        ),
      }))
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: 'sess-demo-repo',
        turn_id: 'turn-stream-p04',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'claude-code',
        model_id: 'claude-sonnet-4-5',
        seq: 50,
        timestamp_ms: Date.now(),
      })
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
    })
    await flush()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-slot="backend-popover"] [data-cascader-agent="codex-acp"]')!.click()
    })
    await flush()
    expect(document.querySelector('[data-slot="backend-popover"] [data-switch-now="codex-acp:gpt-5-codex"]')).not.toBeNull()
    expect(document.querySelector('[data-slot="backend-popover"] [data-switch-next="codex-acp:gpt-5-codex"]')).not.toBeNull()
  })

  it('P0-5: folds error.code inside InlineError Technical Details with copy button, scrolls/highlights/expands outcome_unknown card on inspect_unknown_side_effect, and eliminates UntrustedWebContent & DOM Preview', async () => {
    const el = await mountApp()
    const copySpy = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: copySpy }, configurable: true })

    // Switch to sess-demo-repo and inject an outcome_unknown write card + inspect_unknown_side_effect InlineError
    await act(async () => {
      await useAppStore.getState().selectSession('sess-demo-repo')
    })
    const snap = useAppStore.getState().snapshots['sess-demo-repo']!
    const unknownEntry = {
      seq: 99,
      session_id: 'sess-demo-repo',
      timestamp_ms: Date.now(),
      kind: {
        kind: 'assistant_message' as const,
        bot_id: 'bot-architect',
        turn_id: 'turn-unknown-99',
        attempt_epoch: 1,
        backend_id: 'claude-code',
        model_id: 'claude-sonnet-4-5',
        text: 'Attempted to apply patch before connection dropped.',
        reasoning_summary: null,
        tool_receipts: [
          {
            call_id: 'call-unknown-99',
            tool_name: 'fs_write',
            tier: 'write_or_command_card' as const,
            status: 'outcome_unknown' as const,
            summary: 'Write ui/src/App.tsx',
            affected_target: 'ui/src/App.tsx',
          },
        ],
      },
    }
    await act(async () => {
      useAppStore.setState({
        recoveryQueue: null,
        snapshots: {
          ...useAppStore.getState().snapshots,
          'sess-demo-repo': { ...snap, entries: [...snap.entries, unknownEntry] },
        },
        sessionErrors: {
          ...useAppStore.getState().sessionErrors,
          'sess-demo-repo': {
            session_id: 'sess-demo-repo',
            turn_id: 'turn-unknown-99',
            error: {
              code: 'unknown_side_effect_in_flight',
              message: 'A file write may have completed before the connection dropped.',
              retryable: false,
              recovery_action: {
                kind: 'inspect_unknown_side_effect',
                session_id: 'sess-demo-repo',
                turn_id: 'turn-unknown-99',
              },
            },
          },
        },
      })
    })

    // 1. InlineError hides raw error.code on card front until Technical Details is expanded
    const errCard = el.querySelector('[data-slot="session-inline-error"]')!
    expect(errCard.textContent).not.toContain('unknown_side_effect_in_flight')
    await act(async () => {
      errCard.querySelector<HTMLButtonElement>('[data-inline-error-details-trigger]')!.click()
    })
    expect(errCard.querySelector('[data-inline-error-code]')!.textContent).toContain('unknown_side_effect_in_flight')
    await act(async () => {
      errCard.querySelector<HTMLButtonElement>('[data-inline-error-copy]')!.click()
    })
    expect(copySpy).toHaveBeenCalledWith(expect.stringContaining('unknown_side_effect_in_flight'))

    // 2. Clicking inspect_unknown_side_effect scrolls to, highlights, and expands the matching outcome_unknown card
    const unknownCard = el.querySelector<HTMLElement>('[data-tool-call-id="call-unknown-99"]')!
    expect(unknownCard.getAttribute('data-tool-expanded')).toBe('false')
    const scrollSpy = vi.fn()
    unknownCard.scrollIntoView = scrollSpy
    await act(async () => {
      errCard.querySelector<HTMLButtonElement>('[data-inspect-unknown-btn]')!.click()
    })
    expect(scrollSpy).toHaveBeenCalled()
    expect(unknownCard.getAttribute('data-tool-expanded')).toBe('true')
    expect(unknownCard.getAttribute('data-tool-highlighted')).toBe('true')

    // 3. Zero hardcoded "DOM Preview" or "Diagnose this browser finding (UntrustedWebContent)"
    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
      useAppStore.getState().toggleBrowserDevTools()
    })
    expect(el.querySelector('[data-browser-preview-badge]')!.textContent).toBe('Page Preview')
    expect(el.textContent).not.toContain('DOM Preview')
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-devtools-send="c1"]')!.click()
    })
    const draftAfterDevTools = useAppStore.getState().draftsBySession['sess-demo-repo'] ?? ''
    expect(draftAfterDevTools).not.toContain('UntrustedWebContent')
    expect(draftAfterDevTools).not.toContain('Diagnose this browser finding')
    expect(draftAfterDevTools).toContain('web quote')
  })

  it('P0-6: removes permanent sidebar language dropdown and executes all 5 new Cmd+K CommandPalette actions', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')

    // Left sidebar bottom row MUST NOT contain a permanent language <select>
    expect(el.querySelector('[data-slot="sidebar"] select')).toBeNull()

    const openPaletteAndRun = async (selector: string) => {
      await act(async () => {
        useAppStore.getState().setCommandPaletteOpen(true)
      })
      const item = document.querySelector<HTMLElement>(`[data-slot="command-palette"] ${selector}`)!
      expect(item).not.toBeNull()
      await act(async () => {
        item.click()
      })
      await flush()
    }

    // 1. Toggle Debug Logging
    expect(useAppStore.getState().debugLogStatus?.enabled).toBe(false)
    await openPaletteAndRun('[data-cmd-toggle-debug]')
    expect(useAppStore.getState().debugLogStatus?.enabled).toBe(true)

    // 2. Export Redacted Diagnostic Bundle
    await openPaletteAndRun('[data-cmd-export-debug]')
    expect(cmdSpy).toHaveBeenCalledWith({ op: 'export_debug_bundle', workspace_scope_id: null })

    // 3. Probe All Engines (always passes include_login_shell_path: true)
    await openPaletteAndRun('[data-cmd-probe-engines]')
    expect(cmdSpy).toHaveBeenCalledWith({ op: 'probe_all_backends', include_login_shell_path: true })

    // 4. Bind Working Directory (uses pickAndBindWorkspace)
    const pickSpy = vi.spyOn(demo, 'pickAndBindWorkspace')
    await openPaletteAndRun('[data-cmd-bind-workspace]')
    expect(pickSpy).toHaveBeenCalled()

    // 5. AI One-Sentence Create Bot / Group (opens View 2 and focuses #ai-compose-input)
    await openPaletteAndRun('[data-cmd-ai-compose]')
    expect(useAppStore.getState().activeView).toBe('bots')
    expect(document.activeElement?.id).toBe('ai-compose-input')
  })

  it('P0-2: hides raw 3-axis English enums on engine card fronts and contextualizes onboarding modal by engine state & kind', async () => {
    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setActiveView('usage')
    })

    // Switch to Engines tab under P0-3
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-engines-subtab="engines"]')!.click()
    })
    // Front of engine cards MUST NOT leak raw 3-axis English enum tokens
    const gridText = el.querySelector('[data-slot="backend-grid"]')!.textContent ?? ''
    expect(gridText).not.toContain('signed_out')
    expect(gridText).not.toContain('not_required')
    expect(gridText).not.toContain('direct_llm')

    // 1. CLI/ACP unauthenticated engine (codex-acp) leads with OAuth/PTY and hides Keychain inputs until advanced expanded
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-open-guide-btn="codex-acp"]')!.click()
    })
    const cliDialog = document.querySelector('[data-slot="engine-guide-dialog"]')!
    expect(cliDialog.querySelector('[data-guide-primary-flow="cli_acp"]')).not.toBeNull()
    expect(cliDialog.querySelector('[data-guide-credential-handle]')).toBeNull()
    await act(async () => {
      cliDialog.querySelector<HTMLButtonElement>('[data-guide-advanced-toggle]')!.click()
    })
    expect(cliDialog.querySelector('[data-guide-credential-handle]')).not.toBeNull()
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    await act(async () => {
      const closeBtn = [...cliDialog.querySelectorAll('button')].find((b) => b.textContent === 'Close')
      closeBtn?.click()
    })

    // 2. API engine (anthropic-api) leads with Keychain enrollment and hides inputs until enrollment triggered
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-open-guide-btn="anthropic-api"]')!.click()
    })
    const apiDialog = document.querySelector('[data-slot="engine-guide-dialog"]')!
    expect(apiDialog.querySelector('[data-guide-primary-flow="api"]')).not.toBeNull()
    expect(apiDialog.querySelector('[data-guide-credential-handle]')).toBeNull()
    await act(async () => {
      apiDialog.querySelector<HTMLButtonElement>('[data-guide-keychain-btn]')!.click()
    })
    await flush()
    expect(apiDialog.querySelector('[data-guide-credential-handle]')).not.toBeNull()
  })

  it('P1-1 & P1-3: edits multi-member AI group draft chips & routing, renames/deletes Bot & Group with 5s undo Toast, hides r1, and renders human fallback names, grip, and model selector', async () => {
    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setActiveView('bots')
    })

    // P1-3: Left Bot list hides internal revision tag (r1/r2/r3)
    const reviewerItem = el.querySelector('[data-bot-item="bot-reviewer"]')!
    expect(reviewerItem.textContent).not.toContain('r1')

    // P1-3: Fallback chain displays human engine display_name, drag handle, and engine+model selector (under chain tab)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="chain"]')!.click()
    })
    const slot0 = el.querySelector('[data-fallback-slot="0"]')!
    expect(slot0.querySelector('[data-slot-engine-name]')!.textContent).toBe('Claude Code CLI')
    expect(slot0.querySelector('[data-drag-handle]')).not.toBeNull()
    const newSlotTrigger = el.querySelector<HTMLButtonElement>('[data-fallback-new-slot-cascader]')!
    expect(newSlotTrigger).not.toBeNull()
    await act(async () => {
      newSlotTrigger.click()
    })
    await flush()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-select-model="claude-code:claude-opus-4-1"]')!.click()
    })
    await flush()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-fallback-add-slot-btn]')!.click()
    })
    await flush()
    const selectedBotId = useAppStore.getState().selectedBotId ?? useAppStore.getState().bots[0].bot_id
    const activeBotAfter = useAppStore.getState().bots.find((b) => b.bot_id === selectedBotId)!
    const primaryChain = useAppStore.getState().fallbackChains.find((c) => c.chain_id === activeBotAfter.fallback_chain_id)!
    expect(primaryChain.slots[primaryChain.slots.length - 1].model_id).toBe('claude-opus-4-1')

    // P1-1: AI Group Compose Draft renders ALL generated member chips, edits member 2 name/Soul & routing mode
    await act(async () => {
      await useAppStore.getState().startComposeDraft('Create a frontend squad group for UI audits')
    })
    await flush()
    const chips = el.querySelectorAll<HTMLButtonElement>('[data-compose-member-chip]')
    expect(chips.length).toBeGreaterThanOrEqual(2)
    await act(async () => {
      chips[1].click()
    })
    const draftNameInput = el.querySelector<HTMLInputElement>('[data-compose-draft-name]')!
    await act(async () => {
      setInputValue(draftNameInput, 'A11y Specialist')
    })
    expect(useAppStore.getState().composeDraft?.bots[1].display_name).toBe('A11y Specialist')
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-routing-mode="mention_only"]')!.click()
    })
    expect(useAppStore.getState().composeDraft?.group?.policy.routing_mode.kind).toBe('mention_only')

    // P1-1: Left list Rename Bot + Delete Bot with 5s undo Toast restoring it
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-rename-bot="bot-reviewer"]')!.click()
    })
    const renameInput = el.querySelector<HTMLInputElement>('[data-inline-rename-input]')!
    await act(async () => {
      setInputValue(renameInput, 'Principal Reviewer')
      renameInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    await flush()
    expect(useAppStore.getState().bots.find((b) => b.bot_id === 'bot-reviewer')?.display_name).toBe('Principal Reviewer')

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-delete-bot="bot-reviewer"]')!.click()
    })
    await flush()
    expect(useAppStore.getState().bots.some((b) => b.bot_id === 'bot-reviewer')).toBe(false)
    const botUndoToast = useAppStore.getState().toasts.find((x) => x.icon === 'undo' && x.text.includes('Principal Reviewer'))
    expect(botUndoToast).toBeDefined()
    expect(botUndoToast?.durationMs).toBe(5000)
    await act(async () => {
      await botUndoToast!.action!.run()
    })
    expect(useAppStore.getState().bots.some((b) => b.bot_id === 'bot-reviewer')).toBe(true)

    // P1-1: Delete Group with 5s undo Toast restoring it
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-delete-group="group-core"]')!.click()
    })
    await flush()
    expect(useAppStore.getState().groups.some((g) => g.group_id === 'group-core')).toBe(false)
    const grpUndoToast = useAppStore.getState().toasts.find((x) => x.icon === 'undo' && x.text.includes('Core Engineering Squad'))
    expect(grpUndoToast).toBeDefined()
    expect(grpUndoToast?.durationMs).toBe(5000)
    await act(async () => {
      await grpUndoToast!.action!.run()
    })
    expect(useAppStore.getState().groups.some((g) => g.group_id === 'group-core')).toBe(true)
  })

  it('P1-2, P1-4 & P1-5: renders Markdown code block header+copy, message copy/retry & switchover badge, Enter/Esc annotation input, and GlobalSettings copy-path & unbound tooltip', async () => {
    const el = await mountApp()
    const copySpy = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: copySpy }, configurable: true })

    // P1-2: Inject assistant message containing a fenced TypeScript code block
    await act(async () => {
      await useAppStore.getState().selectSession('sess-demo-repo')
    })
    const snap = useAppStore.getState().snapshots['sess-demo-repo']!
    await act(async () => {
      useAppStore.setState({
        snapshots: {
          ...useAppStore.getState().snapshots,
          'sess-demo-repo': {
            ...snap,
            entries: [
              ...snap.entries,
              {
                seq: 10,
                session_id: 'sess-demo-repo',
                timestamp_ms: Date.now(),
                kind: {
                  kind: 'assistant_message',
                  bot_id: 'bot-architect',
                  turn_id: 'turn-code-10',
                  attempt_epoch: 1,
                  backend_id: 'claude-code',
                  model_id: 'claude-sonnet-4-5',
                  text: 'Here is a sample:\n\n```ts\nconst answer = 42\n```',
                  reasoning_summary: null,
                  tool_receipts: [],
                },
              },
            ],
          },
        },
      })
    })

    // Switchover message retains visible switchover badge while normal message de-emphasizes engine meta
    expect(el.querySelector('[data-switchover-badge]')).not.toBeNull()
    expect(el.querySelector('[data-message-engine-meta]')).not.toBeNull()
    expect(el.querySelector('[data-msg-copy]')).not.toBeNull()
    expect(el.querySelector('[data-msg-retry]')).not.toBeNull()

    // Markdown fenced code block renders language label + 1-click Copy button
    const codeBlock = el.querySelector('[data-slot="code-block"]')!
    expect(codeBlock).not.toBeNull()
    expect(codeBlock.querySelector('[data-code-lang-label]')!.textContent).toBe('ts')
    await act(async () => {
      codeBlock.querySelector<HTMLButtonElement>('[data-code-copy]')!.click()
    })
    expect(copySpy).toHaveBeenCalledWith('const answer = 42')

    // P1-4: Browser annotation input submits on Enter and cancels on Esc
    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
      useAppStore.getState().setBrowserAnnotateMode(true)
    })
    expect(el.querySelector('[data-slot="cua-capsule"]')).toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-preview-element="email-input"]')!.click()
    })
    const noteInput = el.querySelector<HTMLInputElement>('[data-annotate-note-input]')!
    await act(async () => {
      noteInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    expect(el.querySelector('[data-slot="annotate-popover"]')).toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-preview-element="checkout-btn"]')!.click()
    })
    const noteInput2 = el.querySelector<HTMLInputElement>('[data-annotate-note-input]')!
    await act(async () => {
      setInputValue(noteInput2, 'Check primary button contrast')
      noteInput2.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    expect(el.querySelector('[data-slot="untrusted-element-card"]')!.textContent).toContain('Check primary button contrast')

    // P1-5: GlobalSettingsDialog copy-path button & unbound workspace disabled action Tooltip
    const firstScopeId = useAppStore.getState().debugLogStatus!.workspaces[0].workspace_scope_id
    await act(async () => {
      await useAppStore.getState().unbindWorkspace(firstScopeId)
      useAppStore.getState().setSettingsOpen(true)
    })
    await flush()
    const settingsDialog = document.querySelector('[data-slot="global-settings-dialog"]')!
    await act(async () => {
      settingsDialog.querySelector<HTMLButtonElement>('[data-debug-export-all]')!.click()
    })
    await flush()
    const copyPathBtn = settingsDialog.querySelector<HTMLButtonElement>('[data-debug-copy-export-path]')!
    expect(copyPathBtn).not.toBeNull()
    await act(async () => {
      copyPathBtn.click()
    })
    expect(copySpy).toHaveBeenCalledWith(expect.stringContaining('/tmp/hexagon-debug-'))

    // Unbound workspace disabled Export button is focusable (aria-disabled) and reveals accessible Tooltip
    const unboundExportBtn = settingsDialog.querySelector<HTMLButtonElement>(`[data-debug-export-workspace="${firstScopeId}"]`)!
    expect(unboundExportBtn.getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      unboundExportBtn.focus()
    })
    const tip = await vi.waitFor(() => {
      const node = document.querySelector('[data-unbound-tooltip]')
      if (!node) throw new Error('tooltip not mounted')
      return node
    })
    expect(tip.textContent).toContain('unbound')
  })
})

describe('W1-DEMO-P1-UI (Real-Device QA 5 P1 Polish Behavioral Coverage)', () => {
  const setInputValue = (el: HTMLInputElement | HTMLTextAreaElement, value: string) => {
    const proto =
      el instanceof HTMLTextAreaElement
        ? window.HTMLTextAreaElement.prototype
        : window.HTMLInputElement.prototype
    const setter = Object.getOwnPropertyDescriptor(proto, 'value')!.set!
    setter.call(el, value)
    el.dispatchEvent(new Event('input', { bubbles: true }))
  }

  it('P1-1: aligns single-row titlebar with macOS traffic lights (expanded inline / collapsed cleared) and omits sidebar logo', async () => {
    const win = window as unknown as Record<string, unknown>
    const prevTauri = win.__TAURI_INTERNALS__
    win.__TAURI_INTERNALS__ = {}
    try {
      await i18n.changeLanguage('en')
      demo = new DemoTransport({ streamDelayMs: 0 })
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
      host = document.createElement('div')
      document.body.appendChild(host)
      root = createRoot(host)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <App autoBootstrap={false} macOverride={true} />
            <ToastHost />
          </TooltipProvider>,
        )
      })
      const el = host
      const sidebar = el.querySelector<HTMLElement>('[data-slot="sidebar"]')!
      expect(sidebar.getAttribute('data-collapsed')).toBe('false')

      // Expanded: single inline brand row serves as traffic-light-cleared drag strip with zero separate safe-area row
      const brandRow = sidebar.querySelector<HTMLElement>('[data-slot="sidebar-brand-row"]')!
      expect(brandRow).not.toBeNull()
      expect(sidebar.firstElementChild).toBe(brandRow)
      expect(brandRow.hasAttribute('data-tauri-drag-region')).toBe(true)
      expect(brandRow.getAttribute('data-mac-traffic-lights')).toBe('true')
      expect(brandRow.className).toContain('h-9')
      expect(brandRow.className).toContain('pl-[78px]')
      expect(sidebar.querySelector('[data-slot="macos-titlebar-safe-area"]')).toBeNull()
      expect(sidebar.querySelector('[data-slot="hexagon-logo"]')).toBeNull()

      // Cold-start wrapper balances greeting vertically above composer
      const coldStart = el.querySelector<HTMLElement>('[data-slot="cold-start"]')!
      expect(coldStart).not.toBeNull()
      expect(coldStart.parentElement?.className).toContain('min-h-full')

      // Collapsed 56px sidebar reserves empty top safe area and moves controls into <main> header past traffic lights
      await act(async () => {
        useAppStore.getState().setSidebarCollapsed(true)
      })
      expect(sidebar.getAttribute('data-collapsed')).toBe('true')
      const collapsedSafeArea = sidebar.querySelector<HTMLElement>('[data-slot="macos-titlebar-safe-area"]')!
      expect(collapsedSafeArea).not.toBeNull()
      expect(sidebar.firstElementChild).toBe(collapsedSafeArea)
      expect(collapsedSafeArea.hasAttribute('data-tauri-drag-region')).toBe(true)
      expect(sidebar.querySelector('[data-slot="sidebar-brand-row"]')).toBeNull()

      const mainControls = el.querySelector<HTMLElement>('main [data-slot="sidebar-brand-row"][data-collapsed-titlebar-controls="true"]')!
      expect(mainControls).not.toBeNull()
      expect(mainControls.className).toContain('pl-[24px]')
    } finally {
      if (prevTauri === undefined) delete win.__TAURI_INTERNALS__
      else win.__TAURI_INTERNALS__ = prevTauri
    }
  })

  it('P1-2: renders plain-language switchover banners without enum/capsule jargon, readable workspace capsule with hash in tooltip, and accurate 1 word vs 2 words pluralization', async () => {
    const el = await mountApp()
    await act(async () => {
      await useAppStore.getState().selectSession('sess-demo-repo')
    })

    // Inject a quota_exhausted switchover trace whose raw daemon summary intentionally contains leaked jargon
    const snap = useAppStore.getState().snapshots['sess-demo-repo']!
    await act(async () => {
      useAppStore.setState({
        snapshots: {
          ...useAppStore.getState().snapshots,
          'sess-demo-repo': {
            ...snap,
            entries: [
              ...snap.entries,
              {
                seq: 50,
                session_id: 'sess-demo-repo',
                timestamp_ms: Date.now(),
                kind: {
                  kind: 'switchover_notice',
                  trace: {
                    session_id: 'sess-demo-repo',
                    turn_id: 'turn-quota-50',
                    bot_id: 'bot-architect',
                    from_attempt_epoch: 1,
                    to_attempt_epoch: 2,
                    from_backend_id: 'anthropic-api',
                    from_model_id: 'claude-sonnet-4-5',
                    to_backend_id: 'claude-code',
                    to_model_id: 'claude-sonnet-4-5',
                    reason: 'quota_exhausted',
                    handoff_used: true,
                    synced_through_seq: 3,
                    timestamp_ms: Date.now(),
                    summary: 'QuotaExhausted -> Handoff capsule applied',
                  },
                },
              },
            ],
          },
        },
      })
    })

    // Verify natural English prose + zero QuotaExhausted / Handoff capsule applied anywhere in timeline
    const quotaBanner = el.querySelector('[data-slot="switchover-trace"][data-switchover-reason="quota_exhausted"]')!
    expect(quotaBanner).not.toBeNull()
    expect(quotaBanner.textContent).toContain('Architect')
    expect(quotaBanner.textContent).toContain('Claude Code CLI')
    expect(quotaBanner.textContent).toContain('context preserved')
    expect(el.textContent).not.toContain('QuotaExhausted')
    expect(el.textContent).not.toContain('Handoff capsule applied')

    // Switch to zh-CN and verify idiomatic Chinese switchover prose
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    expect(quotaBanner.textContent).toContain('Architect 额度已用完，已无缝切到 Claude Code CLI 并保留上下文')

    await act(async () => {
      await i18n.changeLanguage('en')
    })

    // Bound workspace capsule: bind a directory workspace (dir-<64hex>) and verify face & tooltip show display_name only (W2-R2-FIX-UI #5)
    const dirScope = useAppStore.getState().boundWorkspaces.find((w) => w.kind === 'directory')!
    expect(dirScope.scope_id.startsWith('dir-')).toBe(true)
    await act(async () => {
      await useAppStore.getState().bindWorkspace('sess-demo-repo', dirScope)
    })
    const wsCapsule = el.querySelector<HTMLButtonElement>('[data-workspace-capsule]')!
    expect(wsCapsule.textContent).toContain('billing-service')
    expect(wsCapsule.textContent).not.toContain('dir-')

    await act(async () => {
      wsCapsule.focus()
    })
    const wsTooltip = await vi.waitFor(() => {
      const node = document.querySelector('[data-workspace-scope-tooltip]')
      if (!node) throw new Error('workspace tooltip not mounted')
      return node
    })
    expect(wsTooltip.textContent).toContain('billing-service')
    expect(wsTooltip.textContent).not.toContain(dirScope.scope_id)
    expect(wsTooltip.textContent).not.toContain('dir-')
    expect(wsTooltip.textContent).not.toContain('Scope ID')

    // Singular/plural: Soul word counter in BotsGroupsView renders "1 word" vs "2 words" (zero "1 words")
    await act(async () => {
      useAppStore.getState().setActiveView('bots')
    })
    const soulTextarea = el.querySelector<HTMLTextAreaElement>('[data-bot-card="identity"] textarea')!
    await act(async () => {
      setInputValue(soulTextarea, 'Hello')
    })
    const wordCounter = el.querySelector('[data-soul-word-count]')!
    expect(wordCounter.textContent).toBe('1 word')
    expect(wordCounter.textContent).not.toContain('1 words')

    await act(async () => {
      setInputValue(soulTextarea, 'Hello world')
    })
    expect(wordCounter.textContent).toBe('2 words')
  })

  it('P1-4 (Fallback Pointer Drag): reorders Ordered Fallback Chain slots via Pointer Events with --accent drop indicator and aria-live announcement', async () => {
    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setActiveView('bots')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="chain"]')!.click()
    })

    const slots = el.querySelectorAll<HTMLLIElement>('[data-fallback-slot]')
    expect(slots.length).toBeGreaterThanOrEqual(2)
    // Must use Pointer Events instead of HTML5 draggable
    expect(slots[0].getAttribute('draggable')).toBeNull()
    expect(slots[0].getAttribute('data-slot-backend')).toBe('claude-code')
    expect(slots[1].getAttribute('data-slot-backend')).toBe('codex-acp')

    // Stub predictable vertical geometry for slot rows
    slots.forEach((slotEl, i) => {
      slotEl.getBoundingClientRect = () =>
        ({
          top: 100 + i * 48,
          bottom: 140 + i * 48,
          left: 0,
          right: 400,
          width: 400,
          height: 40,
          x: 0,
          y: 100 + i * 48,
          toJSON: () => ({}),
        }) as DOMRect
    })

    // Drag slot 0 (y=120) down over slot 1 (y=168) -> indicator appears -> pointerup commits reorder
    await act(async () => {
      slots[0].dispatchEvent(
        new PointerEvent('pointerdown', { pointerId: 1, button: 0, clientY: 120, bubbles: true }),
      )
    })
    await act(async () => {
      slots[0].dispatchEvent(
        new PointerEvent('pointermove', { pointerId: 1, button: 0, clientY: 168, bubbles: true }),
      )
    })

    const indicator = el.querySelector('[data-drop-indicator="1"]')
    expect(indicator).not.toBeNull()
    expect(indicator!.className).toContain('bg-[var(--accent)]')

    await act(async () => {
      slots[0].dispatchEvent(
        new PointerEvent('pointerup', { pointerId: 1, button: 0, clientY: 168, bubbles: true }),
      )
    })
    await flush()

    expect(el.querySelector('[data-drop-indicator]')).toBeNull()
    const afterSlots = el.querySelectorAll<HTMLLIElement>('[data-fallback-slot]')
    expect(afterSlots[0].getAttribute('data-slot-backend')).toBe('codex-acp')
    expect(afterSlots[1].getAttribute('data-slot-backend')).toBe('claude-code')
    expect(el.querySelector('[data-fallback-live]')!.textContent).toContain('2')
  })

  it('P1-4 (Long-Message Auto Stick-to-Bottom & pb-14): stays pinned to bottom without scroll-to-bottom pill after sending a 45-line message', async () => {
    const el = await mountApp()
    await act(async () => {
      await useAppStore.getState().selectSession('sess-demo-repo')
    })

    const scroller = el.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!
    // Generous bottom clearance (>= 56px via pb-14) prevents floating pill from covering last message footer
    expect(scroller.className).toContain('pb-14')

    let currentScrollHeight = 800
    Object.defineProperty(scroller, 'scrollHeight', {
      get: () => currentScrollHeight,
      configurable: true,
    })
    Object.defineProperty(scroller, 'clientHeight', { value: 420, configurable: true })
    scroller.scrollTop = 380

    const long45LineMsg = Array.from({ length: 45 }, (_, i) => `Line ${i + 1}: verifying long message stick-to-bottom`).join('\n')
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    await act(async () => {
      setInputValue(textarea, long45LineMsg)
    })

    // Simulate height jump + layout reflow scroll event when sending the 45-line message
    const sendBtn = el.querySelector<HTMLButtonElement>('[data-send-btn]')!
    await act(async () => {
      sendBtn.click()
      currentScrollHeight = 2400
      scroller.dispatchEvent(new Event('scroll'))
    })
    await flush()

    expect(scroller.scrollTop).toBe(2400)
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
  })

  it('P1-5: shows Probe All Engines summary Toast from Cmd+K and neutral empty-log notice on 0 B export (preserving green banner when bytes > 0)', async () => {
    const el = await mountApp()

    // 1. Trigger Probe All Engines from Cmd+K -> localized summary Toast with ready & sign-in counts
    await act(async () => {
      useAppStore.getState().setCommandPaletteOpen(true)
    })
    const probeItem = document.querySelector<HTMLElement>('[data-slot="command-palette"] [data-cmd-probe-engines]')!
    await act(async () => {
      probeItem.click()
    })
    await flush()

    const probeToast = useAppStore
      .getState()
      .toasts.find((toastItem) => toastItem.replaceKey === 'engines:probe-complete')
    expect(probeToast).toBeDefined()
    expect(probeToast!.text).toContain('1/5 ready')
    expect(probeToast!.text).toContain('1 verifying')
    expect(probeToast!.text).toContain('4 need action')

    // 2. Open Settings via quick menu -> standalone Diagnostics tab -> export renders banner + copy button
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-quick-menu-btn]')!.click()
    })
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-open-settings-btn]')!.click()
    })
    await flush()
    const dialog = document.querySelector('[data-slot="global-settings-dialog"]')!
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-settings-tab="diagnostics"]')!.click()
    })
    await flush()
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-debug-export-all]')!.click()
    })
    await flush()
    expect(dialog.querySelector('[data-slot="debug-last-export"]')).not.toBeNull()
    expect(dialog.querySelector('[data-debug-copy-export-path]')).not.toBeNull()
    expect(dialog.querySelector('[data-slot="debug-empty-export-notice"]')).toBeNull()

    // 3. Clear all logs to 0 B -> click Export -> neutral empty-log notice shown, NO green "Exported 0 B" banner!
    await act(async () => {
      await useAppStore.getState().clearDebugLogs(null)
    })
    expect(useAppStore.getState().debugLogStatus?.total_bytes).toBe(0)
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-debug-export-all]')!.click()
    })
    await flush()

    expect(dialog.querySelector('[data-slot="debug-last-export"]')).toBeNull()
    const emptyNotice = dialog.querySelector('[data-slot="debug-empty-export-notice"]')!
    expect(emptyNotice).not.toBeNull()
    expect(emptyNotice.textContent).toContain('No debug logs yet')
  })

  it('P1-3: supports explicit Single-Bot / Multi-Bot Group mode toggle and 1-click member chip add/remove on compose drafts before confirming into View 1', async () => {
    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setActiveView('bots')
    })

    const composeInput = el.querySelector<HTMLInputElement>('[data-ai-compose-input]')!

    // 1. Explicitly select Single Bot even with "team" in prompt -> generates single Bot draft
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-mode="bot"]')!.click()
      setInputValue(composeInput, 'Review code for my team')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ai-compose-submit]')!.click()
    })
    await flush()
    expect(useAppStore.getState().composeDraft?.kind).toBe('bot')
    expect(useAppStore.getState().composeDraft?.bots).toHaveLength(1)
    // Minimum 1 member enforced: remove button is hidden when only 1 member exists
    expect(el.querySelector('[data-compose-remove-member]')).toBeNull()

    // 2. Add a member chip right on the draft card -> promotes to multi-member draft & allows editing + removing
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-add-member]')!.click()
    })
    expect(useAppStore.getState().composeDraft?.bots).toHaveLength(2)
    expect(useAppStore.getState().composeDraft?.group).not.toBeNull()
    expect(el.querySelectorAll('[data-compose-member-chip]')).toHaveLength(2)
    expect(el.querySelectorAll('[data-compose-remove-member]')).toHaveLength(2)

    // Remove the newly added member -> returns cleanly to 1 member
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-remove-member="1"]')!.click()
    })
    expect(useAppStore.getState().composeDraft?.bots).toHaveLength(1)

    // 3. Switch to Multi-Bot Group with 3-member preset -> generates 3 members, add/edit/confirm into View 1
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-mode="group"]')!.click()
    })
    const size3Btn = el.querySelector<HTMLButtonElement>('[data-compose-size="3"]')!
    expect(size3Btn).not.toBeNull()
    await act(async () => {
      size3Btn.click()
      setInputValue(composeInput, 'Release readiness audit')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ai-compose-submit]')!.click()
    })
    await flush()

    expect(useAppStore.getState().composeDraft?.kind).toBe('group')
    expect(useAppStore.getState().composeDraft?.bots).toHaveLength(3)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-add-member]')!.click()
    })
    expect(useAppStore.getState().composeDraft?.bots).toHaveLength(4)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-remove-member="3"]')!.click()
    })
    expect(useAppStore.getState().composeDraft?.bots).toHaveLength(3)

    // Confirm cleanly into View 1
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-confirm]')!.click()
    })
    await flush()
    expect(useAppStore.getState().activeView).toBe('chat')
    expect(useAppStore.getState().groups.some((g) => g.member_bot_ids.length === 3)).toBe(true)
  })
})

describe('W15-W2A-UI (Wave 1.5 + Wave 2A · 5 Super-Subsystems Behavioral Coverage)', () => {
  const setInputValue = (el: HTMLInputElement | HTMLTextAreaElement, value: string) => {
    const proto =
      el instanceof HTMLTextAreaElement
        ? window.HTMLTextAreaElement.prototype
        : window.HTMLInputElement.prototype
    const setter = Object.getOwnPropertyDescriptor(proto, 'value')!.set!
    setter.call(el, value)
    el.dispatchEvent(new Event('input', { bubbles: true }))
  }

  it('1. D16/D18 Git Worktrees, GitHub PR & SCM Hooks: 100% hidden on unbound/directory workspaces, full flow on git_repo with SharedCheckout refusal, ETag 304, API budget & SHA-256 hook dialog', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')

    // A. Unbound session (`sess-welcome`): open workspace popover -> ZERO Git/GitHub UI
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-workspace-capsule]')!.click()
    })
    await flush()
    expect(document.querySelector('[data-slot="workspace-popover"]')).not.toBeNull()
    expect(document.querySelector('[data-slot="git-worktree-github-panel"]')).toBeNull()

    // B. Bind plain directory (`billing-service`, kind: 'directory') -> STILL ZERO Git/GitHub UI
    const dirScope = useAppStore.getState().boundWorkspaces.find((w) => w.kind === 'directory')!
    await act(async () => {
      await useAppStore.getState().bindWorkspace('sess-welcome', dirScope)
    })
    await flush()
    expect(document.querySelector('[data-slot="git-worktree-github-panel"]')).toBeNull()

    // Close popover & verify View 4 sidecar also hides Git tab for plain directory
    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
    })
    await flush()
    expect(el.querySelector('[data-slot="sidecar-mode-bar"]')).toBeNull()
    await act(async () => {
      useAppStore.getState().setSidecarOpen(false)
    })

    // C. Switch to git_repo session (`sess-demo-repo`) -> Worktrees, GitHub PRs, ETag 304, Quota & SCM Hook flow
    await act(async () => {
      await useAppStore.getState().selectSession('sess-demo-repo')
      useAppStore.getState().setSidecarTab('git')
      useAppStore.getState().setSidecarOpen(true)
    })
    await flush()

    const gitPanel = el.querySelector('[data-slot="git-worktree-github-panel"]')!
    expect(gitPanel).not.toBeNull()

    // Create a new managed worktree
    const createInput = gitPanel.querySelector<HTMLInputElement>('[data-worktree-create-input]')!
    await act(async () => {
      setInputValue(createInput, 'feat/scm-verify')
    })
    await act(async () => {
      gitPanel.querySelector<HTMLButtonElement>('[data-worktree-create-btn]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'create_managed_worktree' && c.branch_name === 'feat/scm-verify')).toBe(true)
    expect(gitPanel.textContent).toContain('feat/scm-verify')

    // Switch branch on managed worktree
    await act(async () => {
      gitPanel.querySelector<HTMLButtonElement>('[data-worktree-switch-trigger="wt-managed-feat"]')!.click()
    })
    const swInput = gitPanel.querySelector<HTMLInputElement>('[data-worktree-switch-input="wt-managed-feat"]')!
    await act(async () => {
      setInputValue(swInput, 'feat/w2a-browser-v2')
    })
    await act(async () => {
      gitPanel.querySelector<HTMLButtonElement>('[data-worktree-switch-submit="wt-managed-feat"]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'switch_worktree_branch' && c.branch_name === 'feat/w2a-browser-v2')).toBe(true)

    // Reclaim primary SharedCheckout -> red reclaim button is hidden in UI, and store/backend call still refuses fail-closed with calm localized human explanation (zero raw SharedCheckout jargon)
    expect(gitPanel.querySelector<HTMLButtonElement>('[data-worktree-reclaim-btn="wt-shared-main"]')).toBeNull()
    const demoRepoScope = useAppStore.getState().snapshots['sess-demo-repo']?.summary.workspace
    expect(demoRepoScope?.kind).toBe('git_repo')
    await act(async () => {
      if (demoRepoScope && demoRepoScope.kind === 'git_repo') {
        await useAppStore.getState().reclaimManagedWorktree('wt-shared-main', demoRepoScope.scope_id)
      }
    })
    await flush()
    const reclaimNotice = gitPanel.querySelector('[data-slot="worktree-reclaim-notice"]')!
    expect(reclaimNotice).not.toBeNull()
    expect(reclaimNotice.textContent).toContain('primary working checkout')
    expect(reclaimNotice.textContent).not.toContain('SharedCheckout')

    // GitHub PR summary with ETag 304 & API budget (zero raw QuotaReserveGate jargon)
    expect(gitPanel.querySelector('[data-github-pr="142"]')).not.toBeNull()
    expect(gitPanel.querySelector('[data-github-etag-304]')!.textContent).toContain('304')
    const quotaBadge = gitPanel.querySelector('[data-github-quota-budget]')!
    expect(quotaBadge.textContent).toContain('4620 / 5000')
    expect(gitPanel.textContent).not.toContain('QuotaReserveGate')

    // SCM Hook flow: prepare_scm_hook_plan -> SHA-256 confirmation Dialog -> Cancel is fail-closed -> Approve executes
    await act(async () => {
      gitPanel.querySelector<HTMLButtonElement>('[data-scm-hook-push-btn]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'prepare_scm_hook_plan')).toBe(true)
    const hookDialog = document.querySelector('[data-slot="scm-hook-confirm-dialog"]')!
    expect(hookDialog).not.toBeNull()
    expect(hookDialog.querySelector('[data-hook-file-path]')!.textContent).toBe('.git/hooks/pre-push')
    expect(hookDialog.querySelector('[data-hook-file-sha256]')!.textContent).toMatch(/^[0-9a-f]{64}$/)
    expect(hookDialog.querySelector('[data-hook-combined-digest]')!.textContent).toMatch(/^[0-9a-f]{64}$/)

    // Cancel MUST NOT execute hook
    await act(async () => {
      hookDialog.querySelector<HTMLButtonElement>('[data-hook-cancel-btn]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'execute_approved_scm_hook')).toBe(false)

    // Re-prepare & Approve -> calls execute_approved_scm_hook
    await act(async () => {
      gitPanel.querySelector<HTMLButtonElement>('[data-scm-hook-push-btn]')!.click()
    })
    await flush()
    const hookDialog2 = document.querySelector('[data-slot="scm-hook-confirm-dialog"]')!
    await act(async () => {
      hookDialog2.querySelector<HTMLButtonElement>('[data-hook-approve-btn]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'execute_approved_scm_hook')).toBe(true)
  })

  it('2. Wave 2A Built-in Browser: 48px bar, navigate_browser, transparent SVG overlay ImagePoint annotate_browser_element -> untrusted quote without send_message, diagnostics & close_browser_session', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')
    const querySpy = vi.spyOn(demo, 'query')

    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
    })
    await flush()

    // Strict 48px top bar (h-12) and lifecycle open_browser_session + get_browser_frame_summary
    const topbar = el.querySelector<HTMLElement>('[data-slot="browser-topbar"]')!
    expect(topbar.className).toContain('h-12')
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'open_browser_session')).toBe(true)
    expect(querySpy.mock.calls.some(([q]) => q.op === 'get_browser_frame_summary')).toBe(true)

    // Navigate URL -> navigate_browser
    const urlInput = el.querySelector<HTMLInputElement>('[data-browser-url-input]')!
    await act(async () => {
      setInputValue(urlInput, 'https://example.test/checkout')
      urlInput.form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'navigate_browser' && c.action.kind === 'navigate' && c.action.url === 'https://example.test/checkout')).toBe(true)

    // Non-annotate mode interactive click & text input -> dispatch_browser_input
    const overlaySvg = el.querySelector<SVGSVGElement>('[data-slot="browser-overlay"]')!
    expect(overlaySvg).not.toBeNull()
    await act(async () => {
      overlaySvg.dispatchEvent(new MouseEvent('click', { clientX: 120, clientY: 132, bubbles: true }))
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'dispatch_browser_input' && c.action.kind === 'click')).toBe(true)

    // Toggle Annotate mode & click directly on transparent SVG overlay -> annotate_browser_element with ImagePoint -> pin + untrusted quote in composer WITHOUT send_message
    await act(async () => {
      useAppStore.getState().setBrowserAnnotateMode(true)
    })
    await act(async () => {
      overlaySvg.dispatchEvent(new MouseEvent('click', { clientX: 120, clientY: 132, bubbles: true }))
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'annotate_browser_element')).toBe(true)
    expect(el.querySelector('[data-overlay-pin]')).not.toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-annotate-insert]')!.click()
    })
    await flush()
    const card = el.querySelector('[data-slot="untrusted-element-card"]')!
    expect(card).not.toBeNull()
    expect(card.getAttribute('data-trust')).toBe('untrusted_web_content')
    expect(card.textContent).toContain('Web quote (reference only)')
    expect(card.textContent).not.toContain('UntrustedWebContent')
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message')).toBe(false)

    // Verify zh-CN renders 「网页引用（仅作参考）」
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    expect(card.textContent).toContain('网页引用（仅作参考）')
    await act(async () => {
      await i18n.changeLanguage('en')
    })

    // Diagnostics drawer backed by get_browser_diagnostics
    await act(async () => {
      useAppStore.getState().toggleBrowserDevTools()
    })
    await flush()
    expect(querySpy.mock.calls.some(([q]) => q.op === 'get_browser_diagnostics')).toBe(true)
    expect(el.querySelector('[data-console-entry="c1"]')).not.toBeNull()

    // Closing sidecar MUST dispatch close_browser_session
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-browser-close-btn]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'close_browser_session')).toBe(true)
  })

  it('3. D18/D19 MCP Multiplexer (View 3) + Bot Skill Binding (View 2): all 5 localized MCP states, Start/Stop/Reclaim, global Skills & per-Bot 1-click skill toggle', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')

    // Settings -> MCP tab (relocated from EnginesUsageView in W32A)
    await act(async () => {
      useAppStore.getState().openSettingsOnTab('mcp')
    })
    await flush()

    const mcpSection = document.querySelector('[data-slot="settings-mcp-tab"]')!
    expect(mcpSection).not.toBeNull()
    expect(el.querySelector('[data-slot="mcp-skills-section"]')).toBeNull()

    // All 5 states rendered with localized human labels (ZERO raw Dormant/Starting/Warm/Draining/Tripped enum strings)
    expect(mcpSection.querySelector('[data-mcp-status-badge="dormant"]')!.textContent).toContain('Standby (0 RAM)')
    expect(mcpSection.querySelector('[data-mcp-status-badge="starting"]')!.textContent).toContain('Starting up')
    expect(mcpSection.querySelector('[data-mcp-status-badge="warm"]')!.textContent).toContain('Active')
    expect(mcpSection.querySelector('[data-mcp-status-badge="draining"]')!.textContent).toContain('Scaling down')
    expect(mcpSection.querySelector('[data-mcp-status-badge="tripped"]')!.textContent).toContain('Paused (limit reached)')
    expect(mcpSection.textContent).not.toMatch(/\b(Dormant|Warm|Draining|Tripped)\b/)

    // Tool count, Scale-to-Zero countdown & RSS memory visible
    const fsCard = mcpSection.querySelector('[data-mcp-server-card="mcp-filesystem"]')!
    expect(fsCard.querySelector('[data-mcp-tool-count]')!.textContent).toContain('6 cached tools')
    expect(fsCard.querySelector('[data-mcp-idle-countdown]')!.textContent).toContain('210s')
    expect(fsCard.querySelector('[data-mcp-rss]')!.textContent).toContain('MB')

    // Start dormant GitHub MCP -> wake
    await act(async () => {
      mcpSection.querySelector<HTMLButtonElement>('[data-mcp-start-btn="mcp-github"]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'control_mcp_server' && c.server_id === 'mcp-github' && c.action.kind === 'wake')).toBe(true)
    expect(mcpSection.querySelector('[data-mcp-server-card="mcp-github"]')?.getAttribute('data-mcp-state')).toBe('warm')

    // Reclaim warm Filesystem MCP -> dormant
    await act(async () => {
      mcpSection.querySelector<HTMLButtonElement>('[data-mcp-reclaim-btn="mcp-filesystem"]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'control_mcp_server' && c.server_id === 'mcp-filesystem' && c.action.kind === 'reclaim')).toBe(true)

    // Stop GitHub MCP -> disable
    await act(async () => {
      mcpSection.querySelector<HTMLButtonElement>('[data-mcp-stop-btn="mcp-github"]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'control_mcp_server' && c.server_id === 'mcp-github' && c.action.kind === 'disable')).toBe(true)

    // Global Skills catalog rendered in Settings -> Skills tab
    await act(async () => {
      useAppStore.getState().openSettingsOnTab('skills')
    })
    await flush()
    const skillsSection = document.querySelector('[data-slot="settings-skills-tab"]')!
    expect(skillsSection.querySelector('[data-skill-manifest="code-review"]')).not.toBeNull()
    expect(skillsSection.querySelector('[data-skill-manifest="tdd-guard"]')).not.toBeNull()

    // Close Settings and verify View 2: Bot detail uses 5 horizontal tabs + toggleable Bot Skills strip under Capabilities
    // Align selected bot's default workspace with the demo repo so workspace-scoped `tdd-guard` is in scope (V412 §10).
    await act(async () => {
      const demoScopeId = useAppStore.getState().boundWorkspaces[0]?.scope_id ?? null
      useAppStore.setState((s) => ({
        settingsOpen: false,
        bots: demoScopeId
          ? s.bots.map((b) =>
              b.bot_id === s.selectedBotId || b.bot_id === s.bots[0]?.bot_id
                ? { ...b, default_workspace_id: demoScopeId }
                : b,
            )
          : s.bots,
      }))
      useAppStore.getState().setActiveView('bots')
    })
    await flush()
    expect(el.querySelectorAll('[data-bot-tab]').length).toBe(5)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="capabilities"]')!.click()
    })
    await flush()

    // Architect starts with code-review bound, tdd-guard unbound -> bind tdd-guard & unbind code-review
    const tddBtn = el.querySelector<HTMLButtonElement>('[data-bot-skill="tdd-guard"]')!
    expect(tddBtn.getAttribute('data-skill-bound')).toBe('false')
    await act(async () => {
      tddBtn.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'bind_bot_skill' && c.skill_name === 'tdd-guard')).toBe(true)
    expect(el.querySelector<HTMLButtonElement>('[data-bot-skill="tdd-guard"]')!.getAttribute('data-skill-bound')).toBe('true')

    const crBtn = el.querySelector<HTMLButtonElement>('[data-bot-skill="code-review"]')!
    expect(crBtn.getAttribute('data-skill-bound')).toBe('true')
    await act(async () => {
      crBtn.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'unbind_bot_skill' && c.skill_name === 'code-review')).toBe(true)
    expect(el.querySelector<HTMLButtonElement>('[data-bot-skill="code-review"]')!.getAttribute('data-skill-bound')).toBe('false')
  })

  it('4. D18 Managed Terminal PTY + OSC 7501: collapsed by default, opened via Cmd+K, streams pty_output, shows OSC exit code & backpressure warning, resizes & terminates', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')

    // Strictly collapsed on cold start (0 visual noise)
    expect(el.querySelector('[data-slot="pty-drawer"]')).toBeNull()

    // Open via Cmd+K -> "Open Managed Terminal PTY"
    await act(async () => {
      useAppStore.getState().setCommandPaletteOpen(true)
    })
    await act(async () => {
      document.querySelector<HTMLElement>('[data-cmd-open-pty]')!.click()
    })
    await flush()

    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'start_pty_session')).toBe(true)
    const drawer = el.querySelector('[data-slot="pty-drawer"]')!
    expect(drawer).not.toBeNull()
    expect(drawer.querySelector('[data-slot="pty-output-buffer"]')!.textContent).toContain('Hexagon managed terminal ready')

    // Send successful command -> green exit 0 OSC 7501 badge
    const ptyInput = drawer.querySelector<HTMLInputElement>('[data-pty-input]')!
    await act(async () => {
      setInputValue(ptyInput, 'echo hello-pty')
    })
    await act(async () => {
      drawer.querySelector<HTMLButtonElement>('[data-pty-send-btn]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'write_pty_input' && c.data.includes('echo hello-pty'))).toBe(true)
    expect(drawer.querySelector('[data-slot="pty-output-buffer"]')!.textContent).toContain('ok: echo hello-pty')
    expect(drawer.querySelector('[data-pty-exit-badge="0"]')).not.toBeNull()

    // Send failing + flood command -> red exit 1 badge AND localized backpressure truncation warning
    await act(async () => {
      setInputValue(ptyInput, 'fail flood')
    })
    await act(async () => {
      drawer.querySelector<HTMLButtonElement>('[data-pty-send-btn]')!.click()
    })
    await flush()
    expect(drawer.querySelector('[data-pty-exit-badge="1"]')).not.toBeNull()
    expect(drawer.querySelector('[data-pty-backpressure-badge]')!.textContent).toContain('Output truncated')

    // Resize PTY session -> resize_pty_session
    await act(async () => {
      drawer.querySelector<HTMLButtonElement>('[data-pty-resize-wide]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'resize_pty_session' && c.dimensions.cols === 120)).toBe(true)
    expect(drawer.querySelector('[data-pty-dimensions]')!.textContent).toContain('120×36')

    // Terminate PTY session -> terminate_pty_session
    await act(async () => {
      drawer.querySelector<HTMLButtonElement>('[data-pty-terminate-btn]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'terminate_pty_session')).toBe(true)
    expect(drawer.querySelector('[data-pty-state="terminated"]')).not.toBeNull()
  })

  it('5. D21 Recovery Banner & Upgrade Status: 100% hidden when empty, renders plain-language top banner for interrupted checkpoints, resolves via confirm_resume/abandon & displays Upgrade Status in Settings', async () => {
    // Part A: 0 checkpoints -> recovery banner is 100% invisible
    const elClean = await mountApp()
    expect(elClean.querySelector('[data-slot="recovery-banner"]')).toBeNull()

    // Open Global Settings -> shows Version & Updates from get_upgrade_status
    await act(async () => {
      useAppStore.getState().setSettingsOpen(true)
    })
    await flush()
    const settingsDialog = document.querySelector('[data-slot="global-settings-dialog"]')!
    const updatesSec = settingsDialog.querySelector('[data-slot="updates-section"]')!
    expect(updatesSec).not.toBeNull()
    expect(updatesSec.querySelector('[data-upgrade-current-version]')!.textContent).toBe('0.2.0')
    expect(updatesSec.querySelector('[data-upgrade-phase-badge]')!.textContent).toContain('Up to date')

    await act(async () => {
      useAppStore.setState({ settingsOpen: false })
    })
    await act(async () => root?.unmount())
    root = null
    host?.remove()
    host = null

    // Part B: Mount with unresolved OutcomeUnknown & PendingHumanApproval checkpoints
    const elRec = await mountApp({
      recoveryCheckpoints: [
        {
          command_id: 'cmd-rec-1',
          action_id: 'act-rec-1',
          session_id: 'sess-demo-repo',
          turn_id: 'turn-rec-1',
          attempt_count: 1,
          max_recovery_attempts: 3,
          status: 'review',
          disposition: { kind: 'outcome_unknown_review', reasons: ['unknown_external_write'] },
          has_unknown_external_write: true,
          has_pending_human_approval: false,
          idempotent_safe: false,
          summary: 'Write patch to src/transport.ts',
        },
        {
          command_id: 'cmd-rec-2',
          action_id: 'act-rec-2',
          session_id: 'sess-demo-repo',
          turn_id: 'turn-rec-2',
          attempt_count: 1,
          max_recovery_attempts: 3,
          status: 'review',
          disposition: { kind: 'pending_human_approval_review', reasons: ['pending_human_approval'] },
          has_unknown_external_write: false,
          has_pending_human_approval: true,
          idempotent_safe: false,
          summary: 'Run repository pre-push hook',
        },
      ],
    })
    const cmdSpy = vi.spyOn(demo, 'command')

    const banner = elRec.querySelector('[data-slot="recovery-banner"]')!
    expect(banner).not.toBeNull()
    expect(banner.textContent).toContain('Write patch to src/transport.ts')
    expect(banner.textContent).toContain('Run repository pre-push hook')
    // Zero raw English protocol enum identifiers
    expect(banner.textContent).not.toContain('OutcomeUnknown')
    expect(banner.textContent).not.toContain('PendingHumanApproval')

    // Confirm & Resume first checkpoint
    await act(async () => {
      banner.querySelector<HTMLButtonElement>('[data-recovery-confirm="cmd-rec-1"]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'resolve_recovery_checkpoint' && c.command_id === 'cmd-rec-1' && c.decision === 'confirm_resume')).toBe(true)
    expect(elRec.querySelector('[data-recovery-checkpoint="cmd-rec-1"]')).toBeNull()

    // Safely Abandon second checkpoint -> banner disappears completely
    await act(async () => {
      elRec.querySelector<HTMLButtonElement>('[data-recovery-abandon="cmd-rec-2"]')!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'resolve_recovery_checkpoint' && c.command_id === 'cmd-rec-2' && c.decision === 'abandon')).toBe(true)
    expect(elRec.querySelector('[data-slot="recovery-banner"]')).toBeNull()
  })

  it('6. Cmd+K Command Palette: lists and executes all 6 new Wave 1.5 / 2A 1-step commands', async () => {
    await mountApp()
    const querySpy = vi.spyOn(demo, 'query')

    // Switch to git_repo session so Git Worktree & GitHub PR commands open directly
    await act(async () => {
      await useAppStore.getState().selectSession('sess-demo-repo')
      useAppStore.getState().setCommandPaletteOpen(true)
    })

    const palette = document.querySelector('[data-slot="command-palette"]')!
    expect(palette.querySelector('[data-cmd-open-browser]')).not.toBeNull()
    expect(palette.querySelector('[data-cmd-switch-worktree]')).not.toBeNull()
    expect(palette.querySelector('[data-cmd-view-github]')).not.toBeNull()
    expect(palette.querySelector('[data-cmd-manage-mcp-skills]')).not.toBeNull()
    expect(palette.querySelector('[data-cmd-open-pty]')).not.toBeNull()
    expect(palette.querySelector('[data-cmd-check-updates-recovery]')).not.toBeNull()

    // 1. Open / Close Built-in Browser
    await act(async () => {
      palette.querySelector<HTMLElement>('[data-cmd-open-browser]')!.click()
    })
    await flush()
    expect(useAppStore.getState().sidecarOpen).toBe(true)
    expect(useAppStore.getState().sidecarTab).toBe('browser')

    // 2. Switch / Create Git Worktree -> opens workspace popover in View 1
    await act(async () => {
      useAppStore.getState().setCommandPaletteOpen(true)
    })
    await act(async () => {
      document.querySelector<HTMLElement>('[data-cmd-switch-worktree]')!.click()
    })
    await flush()
    expect(document.querySelector('[data-slot="workspace-popover"]')).not.toBeNull()

    // 3. View GitHub PR & Checks -> opens View 4 on Git tab
    await act(async () => {
      useAppStore.getState().setCommandPaletteOpen(true)
    })
    await act(async () => {
      document.querySelector<HTMLElement>('[data-cmd-view-github]')!.click()
    })
    await flush()
    expect(useAppStore.getState().sidecarOpen).toBe(true)
    expect(useAppStore.getState().sidecarTab).toBe('git')

    // 4. Manage MCP Servers & Skills -> navigates to View 3
    await act(async () => {
      useAppStore.getState().setCommandPaletteOpen(true)
    })
    await act(async () => {
      document.querySelector<HTMLElement>('[data-cmd-manage-mcp-skills]')!.click()
    })
    await flush()
    expect(useAppStore.getState().activeView).toBe('usage')

    // 5. Open Managed Terminal PTY -> opens PTY drawer
    await act(async () => {
      useAppStore.getState().setCommandPaletteOpen(true)
    })
    await act(async () => {
      document.querySelector<HTMLElement>('[data-cmd-open-pty]')!.click()
    })
    await flush()
    expect(useAppStore.getState().ptyDrawerOpen).toBe(true)

    // 6. Check Updates & Recovery Tasks -> refreshes upgrade status & recovery checkpoints + opens Settings
    await act(async () => {
      useAppStore.getState().setCommandPaletteOpen(true)
    })
    await act(async () => {
      document.querySelector<HTMLElement>('[data-cmd-check-updates-recovery]')!.click()
    })
    await flush()
    expect(querySpy.mock.calls.some(([q]) => q.op === 'get_upgrade_status')).toBe(true)
    expect(querySpy.mock.calls.some(([q]) => q.op === 'list_recovery_checkpoints')).toBe(true)
    expect(useAppStore.getState().settingsOpen).toBe(true)
  })
})

describe('W2-QA-FIX-UI Regressions (Defects 1-6 + B1/B2/B4 Alignment)', () => {
  function setInputValue(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
    const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
    const setter = Object.getOwnPropertyDescriptor(proto, 'value')!.set!
    setter.call(input, value)
    input.dispatchEvent(new Event('input', { bubbles: true }))
  }

  it('Defect 1 (A3c): Zero-WASM JS Shiki renders Rust with static .hx-tk-* classes and tokenizes all 15 languages cleanly', async () => {
    const rustSnippet = [
      '```rust',
      'fn main() {',
      '    // Hexagon zero-WASM syntax check',
      '    let count = 42;',
      '    println!("Hello, Hexagon! {}", count);',
      '}',
      '```',
    ].join('\n')

    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    await act(async () => {
      root!.render(<MarkdownBody>{rustSnippet}</MarkdownBody>)
    })

    const codeBlock = host.querySelector('[data-slot="code-block"]')!
    expect(codeBlock).not.toBeNull()
    expect(codeBlock.querySelector('.shiki-fallback')).toBeNull()
    expect(codeBlock.querySelector('pre.hx-shiki')).not.toBeNull()
    // Multiple distinct static OKLCH token classes rendered synchronously with zero inline style color
    expect(codeBlock.querySelectorAll('.hx-tk-k').length).toBeGreaterThan(0)
    expect(codeBlock.querySelectorAll('.hx-tk-f').length).toBeGreaterThan(0)
    expect(codeBlock.querySelectorAll('.hx-tk-s').length).toBeGreaterThan(0)
    expect(codeBlock.querySelectorAll('.hx-tk-n').length).toBeGreaterThan(0)
    expect(codeBlock.querySelectorAll('.hx-tk-c').length).toBeGreaterThan(0)
    const tokenSpans = [...codeBlock.querySelectorAll<HTMLElement>('[class^="hx-tk-"]')]
    expect(tokenSpans.every((s) => !s.getAttribute('style'))).toBe(true)

    // Verify all 15 non-text languages in SUPPORTED_LANGS tokenize cleanly without throwing
    const langSamples: Record<string, string> = {
      ts: 'export const n: number = 7; // comment\nfunction greet(s: string) { return `hi ${s}`; }',
      tsx: 'export function App() { return <button className="ok">{42}</button>; }',
      js: 'const ok = true; function run() { return "ready"; }',
      jsx: 'const card = <section id="main">{"hello"}</section>;',
      rust: 'fn main() { let x = 1; println!("ok {}", x); }',
      python: 'def run(name):\n    # comment\n    return f"hi {name}" if True else 0',
      bash: '#!/usr/bin/env bash\necho "hello" && exit 0',
      json: '{"name": "hexagon", "count": 3, "ok": true}',
      css: '/* comment */\n.btn { color: red; padding: 4px; }',
      html: '<div id="root">Hello <!-- note --></div>',
      toml: '[package]\nname = "hexagon"\nversion = 1',
      yaml: '# config\nname: hexagon\nenabled: true',
      markdown: '# Title\n\n**bold** `inline`',
      diff: '--- a/file\n+++ b/file\n-old line\n+new line',
      sql: 'SELECT id, name FROM bots WHERE active = 1; -- query',
    }
    const nonTextLangs = SUPPORTED_LANGS.filter((l) => l !== 'text')
    expect(nonTextLangs.length).toBe(15)
    for (const lang of nonTextLangs) {
      const lines = tokenizeCode(langSamples[lang], lang)
      expect(lines, `language ${lang} must tokenize`).not.toBeNull()
      const coloredSpans = lines!.flat().filter((s) => s.className !== null)
      expect(coloredSpans.length, `language ${lang} must emit colored spans`).toBeGreaterThan(0)
    }
  })

  it('Defect 2 (37-hook.png): workspace-popover and overlays use 100% opaque solid surface without fade translucency and lift Radix popper z-index', async () => {
    const el = await mountApp()
    expect(document.querySelector('[data-slot="attach-popover"]')).toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-workspace-capsule]')!.click()
    })
    await flush()

    const popover = document.querySelector<HTMLElement>('[data-slot="workspace-popover"]')!
    expect(popover).not.toBeNull()
    expect(popover.className).toContain('bg-surface')
    expect(popover.className).toContain('border-line-strong')
    expect(popover.className).toContain('opacity-100')
    expect(popover.className).not.toContain('fade-in-0')
    expect(popover.className).not.toContain('fade-out-0')
    expect(popover.className).not.toContain('animate-in')
    expect(popover.className).not.toContain('animate-out')

    // Verify stylesheet source lifts Radix Popper wrapper stacking & enforces opaque surfaces
    const nodeFsSpec = `${'node:'}fs`
    const fsModule = (await import(/* @vite-ignore */ nodeFsSpec)) as {
      readFileSync: (path: string, encoding: string) => string
    }
    const indexCssSource = fsModule.readFileSync('src/index.css', 'utf8')
    expect(indexCssSource).toContain('[data-radix-popper-content-wrapper]')
    expect(indexCssSource).toMatch(/\[data-radix-popper-content-wrapper\][\s\S]*z-index:\s*40\s*!important/)
    expect(indexCssSource).toContain('[data-slot="popover-content"]')
    expect(indexCssSource).toContain('isolation: isolate;')
  })

  it('Defect 3A (B1): bans sess-browser-default when activeSessionId is null, clamps oversized viewports <= 4M px, and isolates session switches', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')
    const subSpy = vi.spyOn(demo, 'subscribe')

    // Viewport clamp math guarantees <= 4,000,000 physical pixels
    expect(browserPhysicalPixels(DEFAULT_BROWSER_VIEWPORT)).toBe(3_840_000)
    expect(browserPhysicalPixels(DEFAULT_BROWSER_VIEWPORT)).toBeLessThanOrEqual(MAX_BROWSER_PHYSICAL_PIXELS)
    const clampedOld = clampBrowserViewport({ width: 1280, height: 800, dpr_milli: 2000 })
    expect(browserPhysicalPixels(clampedOld)).toBeLessThanOrEqual(MAX_BROWSER_PHYSICAL_PIXELS)
    const clamped4k = clampBrowserViewport({ width: 3840, height: 2160, dpr_milli: 2000 })
    expect(browserPhysicalPixels(clamped4k)).toBeLessThanOrEqual(MAX_BROWSER_PHYSICAL_PIXELS)

    // (a) activeSessionId === null -> opening BrowserCuaSidecar makes 0 browser_status / open_browser_session RPCs
    await act(async () => {
      useAppStore.setState({ activeSessionId: null, sidecarOpen: true, sidecarTab: 'browser' })
    })
    await flush()

    expect(el.querySelector('[data-slot="browser-no-session"]')).not.toBeNull()
    expect(subSpy.mock.calls.some(([topic]) => topic.kind === 'browser_status')).toBe(false)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'open_browser_session')).toBe(false)

    // (b) Switching to real activeSessionId subscribes & opens with 1280x750@2x
    const firstSessionId = useAppStore.getState().sessions[0].session_id
    await act(async () => {
      useAppStore.setState({ activeSessionId: firstSessionId })
    })
    await flush()

    const openCall = cmdSpy.mock.calls.find(([c]) => c.op === 'open_browser_session')
    expect(openCall).toBeDefined()
    if (openCall && openCall[0].op === 'open_browser_session') {
      expect(openCall[0].session_id).toBe(firstSessionId)
      expect(openCall[0].session_id).not.toBe('sess-browser-default')
      expect(openCall[0].viewport).toEqual({ width: 1280, height: 750, dpr_milli: 2000 })
    }
    expect(subSpy.mock.calls.some(([t]) => t.kind === 'browser_status' && t.session_id === firstSessionId)).toBe(true)

    // (c) Switching to a second session while an earlier open response is delayed discards the stale response
    const created = await useAppStore.getState().createNewSession()
    expect(created).not.toBeNull()
    const secondSessionId = created!.session_id
    await flush()
    expect(useAppStore.getState().browserSessionId).toBe(secondSessionId)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'close_browser_session' && c.session_id === firstSessionId)).toBe(true)
  })

  it('Defect 3B (B1b/B1c): reads multi-chunk PNG via ReadBrowserFrameChunk into Blob URL, revokes on reopen/nav/close/resync/error, rejects non-PNG, guards Closed navigate, and hides fake checkout in Tauri mode', async () => {
    const createdUrls: string[] = []
    const revokedUrls: string[] = []
    let urlCounter = 0
    const origCreate = URL.createObjectURL
    const origRevoke = URL.revokeObjectURL
    URL.createObjectURL = vi.fn(() => {
      urlCounter += 1
      const u = `blob:hexagon-test-${urlCounter}`
      createdUrls.push(u)
      return u
    })
    URL.revokeObjectURL = vi.fn((u: string) => {
      revokedUrls.push(u)
    })

    try {
      const el = await mountApp()
      const querySpy = vi.spyOn(demo, 'query')
      const cmdSpy = vi.spyOn(demo, 'command')

      await act(async () => {
        useAppStore.getState().setSidecarOpen(true)
      })
      await flush()

      // Multi-chunk (>= 2) read_browser_frame_chunk assembled into real Blob URL bound to <img data-browser-frame-img>
      const chunkCalls = querySpy.mock.calls.filter(([q]) => q.op === 'read_browser_frame_chunk')
      expect(chunkCalls.length).toBeGreaterThanOrEqual(2)
      const img = el.querySelector<HTMLImageElement>('[data-browser-frame-img]')!
      expect(img).not.toBeNull()
      expect(img.getAttribute('src')).toBe(createdUrls[0])

      // Pin an element, then navigate -> old Blob URL revoked AND old overlay pins cleared
      await act(async () => {
        useAppStore.getState().setBrowserAnnotateMode(true)
      })
      const overlay = el.querySelector<SVGSVGElement>('[data-slot="browser-overlay"]')!
      expect(overlay.getAttribute('viewBox')).toBe('0 0 1280 750')
      await act(async () => {
        overlay.dispatchEvent(new MouseEvent('click', { clientX: 120, clientY: 132, bubbles: true }))
      })
      await flush()
      expect(el.querySelectorAll('[data-overlay-pin]').length).toBe(1)

      const urlInput = el.querySelector<HTMLInputElement>('[data-browser-url-input]')!
      await act(async () => {
        setInputValue(urlInput, 'https://example.test/page-2')
        urlInput.form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
      })
      await flush()
      expect(revokedUrls).toContain(createdUrls[0])
      expect(el.querySelectorAll('[data-overlay-pin]').length).toBe(0)
      expect(el.querySelector<HTMLImageElement>('[data-browser-frame-img]')?.getAttribute('src')).toBe(createdUrls[createdUrls.length - 1])

      // Non-PNG MIME must fail closed (no Blob URL created, error + Retry button rendered)
      const latestUrlBeforeBadMime = createdUrls.length
      const origQuery = demo.query.bind(demo)
      querySpy.mockImplementationOnce(async (req) => {
        if (req.op === 'read_browser_frame_chunk') {
          return {
            op: 'browser_frame_chunk',
            session_id: req.session_id,
            sequence: req.sequence,
            mime_type: 'text/html',
            total_bytes: 12,
            offset: 0,
            data_base64: 'PGh0bWw+PC9odG1s',
            next_offset: null,
            done: true,
          }
        }
        return origQuery(req)
      })
      const activeSid = useAppStore.getState().activeSessionId!
      const curFrame = useAppStore.getState().browserFrame!
      await act(async () => {
        await useAppStore.getState().fetchBrowserFrameBlob(activeSid, curFrame)
      })
      await flush()
      expect(createdUrls.length).toBe(latestUrlBeforeBadMime)
      expect(el.querySelector('[data-slot="browser-frame-error"]')).not.toBeNull()
      expect(el.querySelector('[data-browser-retry-btn]')).not.toBeNull()

      // Closing sidecar revokes Blob URL & sets closed; navigating while closed reopens first (and blocks raw navigate if open fails)
      await act(async () => {
        await useAppStore.getState().closeBrowserSession(activeSid)
      })
      await flush()
      expect(useAppStore.getState().browserLifecycle).toBe('closed')
      expect(el.querySelector('[data-slot="browser-empty-state"]')).not.toBeNull()
      expect(el.querySelector('[data-browser-reopen-btn]')).not.toBeNull()
      expect(el.textContent).not.toContain('Receipt Email Field')
      expect(el.textContent).not.toContain('Primary Checkout CTA')

      const origCmd = demo.command.bind(demo)
      cmdSpy.mockImplementationOnce(async (req) => {
        if (req.op === 'open_browser_session') {
          throw new ProtocolErrorException({
            code: 'browser_unavailable',
            message: 'Chrome missing',
            retryable: true,
            recovery_action: { kind: 'retry' },
          })
        }
        return origCmd(req)
      })
      const navCountBefore = cmdSpy.mock.calls.filter(([c]) => c.op === 'navigate_browser').length
      await act(async () => {
        setInputValue(urlInput, 'https://example.test/blocked-while-closed')
        urlInput.form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
      })
      await flush()
      // Open failed -> MUST NOT dispatch raw navigate_browser while closed!
      expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'navigate_browser').length).toBe(navCountBefore)

      // Real Tauri mode (`client.mode === 'tauri'`) NEVER renders hardcoded fake checkout elements even when ready
      const tauriProxy: HexClient = {
        mode: 'tauri',
        query: (req) => demo.query(req),
        command: (req) => demo.command(req),
        pickAndBindWorkspace: () => demo.pickAndBindWorkspace(),
        subscribe: (topic, handlers, opts) => demo.subscribe(topic, handlers, opts),
        unsubscribe: (id) => demo.unsubscribe(id),
        setResyncHandler: (h) => demo.setResyncHandler(h),
        setHostErrorHandler: (h) => demo.setHostErrorHandler(h),
        setHostCommandAckHandler: (h) => demo.setHostCommandAckHandler(h),
        setWorkspaceBoundHandler: (h) => demo.setWorkspaceBoundHandler(h),
        getDaemonInstanceEpoch: () => demo.getDaemonInstanceEpoch(),
        dispose: async () => {},
      }
      await act(async () => {
        useAppStore.setState({ client: tauriProxy })
        await useAppStore.getState().openBrowserSession(activeSid, DEFAULT_BROWSER_VIEWPORT)
      })
      await flush()
      expect(useAppStore.getState().browserLifecycle).toBe('ready')
      expect(el.querySelector('[data-browser-frame-img]')).not.toBeNull()
      expect(el.querySelector('[data-preview-element]')).toBeNull()
      expect(el.textContent).not.toContain('Receipt Email Field')
      expect(el.textContent).not.toContain('Primary Checkout CTA')
      expect(el.textContent).not.toContain('Payment Validation Alert')
    } finally {
      URL.createObjectURL = origCreate
      URL.revokeObjectURL = origRevoke
    }
  })

  it('Defect 3C (B1c): mapOverlayClickToImagePoint strips object-fit letterboxing, rejects boundaries, sends cssPixel+0.5 wire coordinates, and preserves integer UI pins', async () => {
    const vp = { width: 1280, height: 750 }

    // 1. Equal-ratio scaling away from origin (1280x750 scaled into 640x375 at offset left=100, top=50)
    const scaledRect = { left: 100, top: 50, width: 640, height: 375 }
    const scaledPt = mapOverlayClickToImagePoint(100 + 400, 50 + 250, scaledRect, vp)
    expect(scaledPt).toEqual({ x: 800.5, y: 500.5, width: 1280, height: 750 })

    // 2. IEEE-754 drift elimination on 750-high viewport at cssY = 27
    const fullRect = { left: 0, top: 0, width: 1280, height: 750 }
    const driftHit = mapOverlayClickToCssPixel(100.2, 27.1, fullRect, vp)
    expect(driftHit).toEqual({ cssX: 100, cssY: 27, width: 1280, height: 750 })
    const driftPt = mapOverlayClickToImagePoint(100.2, 27.1, fullRect, vp)!
    expect(driftPt).toEqual({ x: 100.5, y: 27.5, width: 1280, height: 750 })
    expect(Math.floor((driftPt.y! / driftPt.height!) * 750)).toBe(27)

    // 3. Horizontal letterboxing rejection (wide 1000x375 container -> contentW=640, left bar=180px, right bar=180px)
    const wideRect = { left: 20, top: 10, width: 1000, height: 375 }
    expect(mapOverlayClickToImagePoint(20 + 100, 10 + 180, wideRect, vp)).toBeNull() // left bar
    expect(mapOverlayClickToImagePoint(20 + 850, 10 + 180, wideRect, vp)).toBeNull() // right bar

    // 4. Vertical letterboxing rejection (tall 640x600 container -> contentH=375, top bar=112.5px, bottom bar=112.5px)
    const tallRect = { left: 0, top: 0, width: 640, height: 600 }
    expect(mapOverlayClickToImagePoint(320, 50, tallRect, vp)).toBeNull() // top bar
    expect(mapOverlayClickToImagePoint(320, 550, tallRect, vp)).toBeNull() // bottom bar

    // 5. Bottom-right last valid pixel (contentLeft + contentW - 0.01, contentTop + contentH - 0.01)
    const lastValidPt = mapOverlayClickToImagePoint(100 + 640 - 0.01, 50 + 375 - 0.01, scaledRect, vp)!
    expect(lastValidPt).toEqual({ x: 1279.5, y: 749.5, width: 1280, height: 750 })
    expect(Math.floor((lastValidPt.x! / lastValidPt.width!) * 1280)).toBe(1279)
    expect(Math.floor((lastValidPt.y! / lastValidPt.height!) * 750)).toBe(749)

    // 6. Right/bottom exclusive boundary and just-outside points strictly rejected (null)
    expect(mapOverlayClickToImagePoint(100 + 640, 50 + 100, scaledRect, vp)).toBeNull() // localX === contentW
    expect(mapOverlayClickToImagePoint(100 + 100, 50 + 375, scaledRect, vp)).toBeNull() // localY === contentH
    expect(mapOverlayClickToImagePoint(100 - 0.01, 50 + 100, scaledRect, vp)).toBeNull() // localX === -0.01
    expect(mapOverlayClickToImagePoint(100 + 640 + 0.01, 50 + 100, scaledRect, vp)).toBeNull() // localX === contentW + 0.01

    // 7. End-to-end overlay click: letterbox click dispatches 0 RPCs; valid click sends +0.5 wire coords & renders integer pin
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
      useAppStore.getState().setBrowserAnnotateMode(true)
    })
    await flush()

    const overlay = el.querySelector<SVGSVGElement>('[data-slot="browser-overlay"]')!
    overlay.getBoundingClientRect = () => ({
      left: 0,
      top: 0,
      right: 1000,
      bottom: 375,
      width: 1000,
      height: 375,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    })

    // Click inside left horizontal letterbox bar (x=50 < 180) -> strictly 0 annotate_browser_element calls!
    await act(async () => {
      overlay.dispatchEvent(new MouseEvent('click', { clientX: 50, clientY: 180, bubbles: true }))
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'annotate_browser_element')).toBe(false)

    // Valid click inside content box (contentLeft=180, localX=320 -> cssX=640; localY=13.7 -> cssY=27)
    await act(async () => {
      overlay.dispatchEvent(new MouseEvent('click', { clientX: 180 + 320, clientY: 13.7, bubbles: true }))
    })
    await flush()
    const annotateCall = cmdSpy.mock.calls.find(([c]) => c.op === 'annotate_browser_element')
    expect(annotateCall).toBeDefined()
    if (annotateCall && annotateCall[0].op === 'annotate_browser_element') {
      expect(annotateCall[0].point).toEqual({ x: 640.5, y: 27.5, width: 1280, height: 750 })
    }
    const pinEl = el.querySelector<SVGGElement>('[data-overlay-pin="1"]')!
    expect(pinEl).not.toBeNull()
    expect(Number.isInteger(Number(pinEl.getAttribute('data-pin-x')))).toBe(true)
    expect(Number.isInteger(Number(pinEl.getAttribute('data-pin-y')))).toBe(true)
  })

  it('Defect 4 (P1 UX): formats ProtocolErrors in plain language without raw code suffix, deduplicates active error toasts, and clears them on view switch', async () => {
    await i18n.changeLanguage('en')
    const valMsg = formatProtocolErrorMessage({
      code: 'validation_failed',
      message: 'ValidationFailed',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(valMsg).not.toContain('ValidationFailed')
    expect(valMsg).not.toContain('validation_failed')

    const unauthMsg = formatProtocolErrorMessage({
      code: 'unauthorized',
      message: 'Unauthorized',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(unauthMsg).not.toContain('Unauthorized')
    expect(unauthMsg).not.toContain('unauthorized')

    const sharedMsg = formatProtocolErrorMessage({
      code: 'validation_failed',
      message: 'Cannot reclaim SharedCheckout primary tree',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(sharedMsg).not.toContain('SharedCheckout')
    expect(sharedMsg.toLowerCase()).toContain('protected')

    // ToastPill hides raw `（code）` text while preserving `data-toast-code`
    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    await act(async () => {
      root!.render(<ToastPill tone="err" text={valMsg} code="validation_failed" />)
    })
    const pill = host.querySelector('[data-slot="toast"]')!
    expect(pill.getAttribute('data-toast-code')).toBe('validation_failed')
    expect(pill.textContent).toBe(valMsg)
    expect(pill.textContent).not.toContain('（validation_failed）')

    // Deduplication & view-switch cleanup
    useAppStore.setState({ toasts: [], activeView: 'chat' })
    const id1 = useAppStore.getState().pushToast({ tone: 'err', text: unauthMsg, code: 'unauthorized' })
    const id2 = useAppStore.getState().pushToast({ tone: 'err', text: unauthMsg, code: 'unauthorized' })
    expect(id2).toBe(id1)
    expect(useAppStore.getState().toasts.length).toBe(1)

    useAppStore.getState().pushToast({ tone: 'ok', text: 'Saved cleanly' })
    expect(useAppStore.getState().toasts.length).toBe(2)

    useAppStore.getState().setActiveView('bots')
    expect(useAppStore.getState().toasts.some((x) => x.tone === 'err')).toBe(false)
    expect(useAppStore.getState().toasts.some((x) => x.tone === 'ok')).toBe(true)
  })

  it('Defect 5 (B4b/B4c): PTY Terminated never shows exit 0, null exited maps to terminated, and bare OSC 7501 done shows neutral completion badge', async () => {
    const el = await mountApp()
    await act(async () => {
      await useAppStore.getState().startPtySession({ cols: 100, rows: 24 })
    })
    await flush()

    const ptyId = useAppStore.getState().ptySession!.pty_session_id
    const drawer = el.querySelector('[data-slot="pty-drawer"]')!

    // 1. Bare OSC 7501 `done` with `exit_code: null` renders neutral completion badge (NO fabricated exit 0!)
    await act(async () => {
      demo.emitPtyEvent(ptyId, {
        kind: 'osc7501',
        seq: 10,
        event: {
          pty_session_id: ptyId,
          phase: 'command_completed',
          status_text: 'done',
          truncated: false,
          exit_code: null,
          command_label: 'printf ok',
          duration_ms: 12,
          observed_at_ms: Date.now(),
        },
      })
    })
    await flush()
    const doneBadge = drawer.querySelector('[data-pty-exit-badge="done"]')!
    expect(doneBadge).not.toBeNull()
    expect(doneBadge.textContent).toBe('Command finished')
    expect(doneBadge.textContent).not.toContain('exit 0')

    // 2. Run a command producing exit 0, then voluntarily terminate -> ONLY Terminated, zero exit 0!
    await act(async () => {
      await useAppStore.getState().writePtyInput('echo hi\n', 'standard')
    })
    await flush()
    expect(drawer.querySelector('[data-pty-exit-badge="0"]')).not.toBeNull()

    await act(async () => {
      await useAppStore.getState().terminatePtySession(false)
    })
    await flush()
    expect(drawer.querySelector('[data-pty-state="terminated"]')).not.toBeNull()
    expect(drawer.querySelector('[data-pty-exit-badge]')).toBeNull()
    expect(drawer.querySelector('[data-pty-exited-line]')).toBeNull()
    expect(drawer.textContent).not.toContain('exit 0')
    expect(useAppStore.getState().ptyExited?.exit_code).toBeNull()

    // 3. Streamed `exited` event with `exit_code: null` maps to `terminated` (never `exited` / `0`)
    await act(async () => {
      await useAppStore.getState().startPtySession({ cols: 100, rows: 24 })
    })
    await flush()
    const ptyId2 = useAppStore.getState().ptySession!.pty_session_id
    await act(async () => {
      demo.emitPtyEvent(ptyId2, {
        kind: 'exited',
        seq: 99,
        pty_session_id: ptyId2,
        exit_code: null,
        cleanup: 'confirmed',
        timestamp_ms: Date.now(),
      })
    })
    await flush()
    expect(useAppStore.getState().ptySession?.state).toBe('terminated')
    expect(useAppStore.getState().ptyExited?.exit_code).toBeNull()
    expect(drawer.querySelector('[data-pty-state="terminated"]')).not.toBeNull()
    expect(drawer.querySelector('[data-pty-exited-line]')).toBeNull()
  })

  it('Defect 6 (A2b/A2c/A3b): readableWorkspaceName guards raw 8+ hex scope IDs everywhere, count read chip pluralizes 1 word vs 2 words, and auto group naming avoids mid-word truncation', async () => {
    // A2b: raw 8-char & 64-char scope hashes fall back cleanly while preserving readable names
    expect(readableWorkspaceDisplayName('dir-6b80396a', 'Bound directory')).toBe('Bound directory')
    expect(readableWorkspaceDisplayName('git-742ebc07', 'Bound directory')).toBe('Bound directory')
    expect(readableWorkspaceDisplayName('plain-notes/', 'Bound directory')).toBe('plain-notes')
    const rawHashWs = {
      kind: 'directory' as const,
      scope_id: `dir-${'6b80396a'.repeat(8)}`,
      dir_hash: '6b80396a'.repeat(8),
      display_name: 'dir-6b80396a',
    }
    expect(readableWorkspaceName(rawHashWs, 'Bound directory')).toBe('Bound directory')

    const el = await mountApp()
    const activeSid = useAppStore.getState().activeSessionId!
    const snap = useAppStore.getState().snapshots[activeSid]
    await act(async () => {
      useAppStore.setState({
        sessions: useAppStore.getState().sessions.map((s) =>
          s.session_id === activeSid ? { ...s, workspace: rawHashWs } : s,
        ),
        snapshots: {
          ...useAppStore.getState().snapshots,
          [activeSid]: {
            ...snap,
            summary: { ...snap.summary, workspace: rawHashWs },
            entries: [
              ...snap.entries,
              {
                seq: snap.head_seq + 1,
                session_id: activeSid,
                timestamp_ms: Date.now(),
                kind: {
                  kind: 'assistant_message',
                  turn_id: 'turn-count-singular',
                  bot_id: 'bot-architect',
                  attempt_epoch: 1,
                  backend_id: 'claude-code',
                  model_id: 'claude-sonnet-4-5',
                  text: 'Unchanged prose saying 1 words verbatim.',
                  reasoning_summary: null,
                  tool_receipts: [
                    {
                      call_id: 'call-count-1',
                      tool_name: 'count',
                      tier: 'read_chip',
                      status: 'committed',
                      summary: '1 words · 1 characters',
                      affected_target: null,
                    },
                    {
                      call_id: 'call-count-2',
                      tool_name: 'count',
                      tier: 'read_chip',
                      status: 'committed',
                      summary: '2 words · 5 characters',
                      affected_target: null,
                    },
                  ],
                },
              },
            ],
          },
        },
      })
    })
    await flush()

    // Sidebar and workspace capsule both show fallback instead of raw `dir-6b80396a`
    expect(el.querySelector('[data-sidebar-workspace-name]')!.textContent).toBe('Bound directory')
    expect(el.querySelector('[data-workspace-display-name]')!.textContent).toBe('Bound directory')

    // A2c: `count` read chips render grammatical singular/plural while assistant prose stays untouched
    // Under P1-2, >=2 consecutive read chips collapse into ReadExplorationGroup -> expand to verify chip pluralization
    const readGroupToggle = el.querySelector<HTMLButtonElement>('[data-read-group-toggle]')
    if (readGroupToggle) {
      await act(async () => {
        readGroupToggle.click()
      })
    }
    const chipsText = [...el.querySelectorAll('[data-tier="read_chip"] [data-slot="code-chip"]')].map(
      (n) => n.textContent ?? '',
    )
    expect(chipsText).toContain('count · 1 word · 1 character')
    expect(chipsText).toContain('count · 2 words · 5 characters')
    expect(el.textContent).toContain('Unchanged prose saying 1 words verbatim.')

    // A3b: Auto group naming never truncates "三位成" or "thre" mid-word
    const zhTitle = formatDraftTitle('创建一个群组，包含产品经理、开发和测试三位成员')
    expect(zhTitle).toBe('创建一个群组，包含产品经理、开发和测试三位成员')
    expect(zhTitle).not.toMatch(/三位成$/)

    const enTitle = formatDraftTitle(
      'Create a group of three Bots for a release review: writer, reviewer, and QA.',
    )
    expect(enTitle).not.toMatch(/\bthre$/)
    expect(enTitle).toContain('three Bots')
  })

  it('Handoff 3 (B2/B2d): switching Git workspace auto-refreshes list_worktrees, isolates reclaim notices, and strictly distinguishes rejected_shared_checkout from unauthorized', async () => {
    const el = await mountApp()
    const querySpy = vi.spyOn(demo, 'query')
    const cmdSpy = vi.spyOn(demo, 'command')
    const activeSid = useAppStore.getState().activeSessionId!

    // Switch to a second Git repository workspace -> bindWorkspace must auto-refresh list_worktrees(scopeB)
    const repoB = makeDemoWorkspaceFromPath('/Users/demo/second-git-repo')
    expect(repoB.kind).toBe('git_repo')
    if (repoB.kind !== 'git_repo') return

    // Seed a stale reclaim notice from repo A before switching to repo B
    useAppStore.setState({
      worktreeReclaimNotice: {
        workspaceScopeId: 'git-' + '0'.repeat(64),
        worktreeId: 'wt-stale-a',
        outcome: { kind: 'rejected_shared_checkout' },
      },
    })

    await act(async () => {
      await useAppStore.getState().bindWorkspace(activeSid, repoB)
    })
    await flush()

    // Auto-refreshed list_worktrees for repo B AND cleared stale reclaim notice from repo A
    expect(
      querySpy.mock.calls.some(([q]) => q.op === 'list_worktrees' && q.workspace_scope_id === repoB.scope_id),
    ).toBe(true)
    expect(useAppStore.getState().worktreeReclaimNotice).toBeNull()
    const repoBWorktrees = useAppStore.getState().worktreesByScope[repoB.scope_id] ?? []
    expect(repoBWorktrees.length).toBeGreaterThan(0)

    // Open sidecar Git tab and verify branch switch uses repo B's refreshed worktree_id
    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
      useAppStore.getState().setSidecarTab('git')
    })
    await flush()

    const wtIdB = repoBWorktrees[0].worktree_id
    await act(async () => {
      el.querySelector<HTMLButtonElement>(`[data-worktree-switch-trigger="${wtIdB}"]`)!.click()
    })
    const switchInput = el.querySelector<HTMLInputElement>(`[data-worktree-switch-input="${wtIdB}"]`)!
    await act(async () => {
      setInputValue(switchInput, 'qa-second')
      switchInput.form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    await flush()
    expect(
      cmdSpy.mock.calls.some(
        ([c]) => c.op === 'switch_worktree_branch' && c.worktree_id === wtIdB && c.branch_name === 'qa-second',
      ),
    ).toBe(true)

    // Reclaiming primary shared checkout -> UI hides reclaim button, and store/backend call returns rejected_shared_checkout protected notice (NOT unauthorized)
    expect(el.querySelector<HTMLButtonElement>(`[data-worktree-reclaim-btn="${wtIdB}"]`)).toBeNull()
    await act(async () => {
      await useAppStore.getState().reclaimManagedWorktree(wtIdB, repoB.scope_id)
    })
    await flush()
    const reclaimBanner = el.querySelector('[data-slot="worktree-reclaim-notice"]')!
    expect(reclaimBanner).not.toBeNull()
    expect(reclaimBanner.textContent).toContain('primary working checkout')

    // Genuine Unauthorized error displays plain-language unauthorized toast (NEVER misreported as shared checkout!)
    const origCmd = demo.command.bind(demo)
    cmdSpy.mockImplementationOnce(async (req) => {
      if (req.op === 'reclaim_managed_worktree') {
        throw new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Unauthorized: missing desktop host authorization for SharedCheckout',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origCmd(req)
    })
    useAppStore.setState({ toasts: [] })
    await act(async () => {
      await useAppStore.getState().reclaimManagedWorktree(wtIdB, repoB.scope_id, 'tombstone_to_trash')
    })
    await flush()
    const errToast = useAppStore.getState().toasts.find((x) => x.tone === 'err')!
    expect(errToast).toBeDefined()
    expect(errToast.code).toBe('unauthorized')
    expect(errToast.text.toLowerCase()).toContain('authorization')
    expect(errToast.text.toLowerCase()).not.toContain('primary working checkout')
  })

  it('B3d: EnginesUsageView and BotsGroupsView show neutral workspace skills rebind hint when empty or global-only, hide when workspace skills exist, with zero error toasts or auto-rebind', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')
    const pickSpy = vi.spyOn(demo, 'pickAndBindWorkspace')

    const expectedHint = 'If workspace skills are missing, re-select the working folder and refresh'
    const globalSkill: SkillManifestSummary = {
      name: 'global-lint',
      trigger_description: 'Global style check',
      scope: { kind: 'global' },
      content_digest: 'a'.repeat(64),
      revision: 1,
      slash_command: null,
      lifecycle_hook: null,
    }
    const workspaceSkill: SkillManifestSummary = {
      name: 'workspace-deploy',
      trigger_description: 'Workspace deploy helper',
      scope: { kind: 'workspace', workspace_scope_id: `git-${'b'.repeat(64)}` },
      content_digest: 'b'.repeat(64),
      revision: 1,
      slash_command: null,
      lifecycle_hook: null,
    }

    const assertNoErrorOrAutoRebind = () => {
      expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
      expect(pickSpy).not.toHaveBeenCalled()
      expect(
        cmdSpy.mock.calls.some(
          ([c]) =>
            c.op === 'bind_workspace' ||
            c.op === 'switch_workspace' ||
            c.op === 'bind_workspace_path',
        ),
      ).toBe(false)
    }

    const assertNeutralHint = (hintEl: Element | null) => {
      expect(hintEl).not.toBeNull()
      expect(hintEl!.textContent).toBe(expectedHint)
      expect(hintEl!.className).toContain('text-[11.5px]')
      expect(hintEl!.className).toContain('text-ink-3')
      expect(hintEl!.className).not.toMatch(/\b(text-err|text-warn|bg-err|bg-warn|text-red)\b/)
    }

    // 1. Empty skillManifests ([]) -> Settings -> Skills tab AND BotsGroupsView show neutral muted hint
    await act(async () => {
      useAppStore.getState().openSettingsOnTab('skills')
    })
    await flush()
    await act(async () => {
      useAppStore.setState({ skillManifests: [], toasts: [] })
    })
    await flush()
    assertNeutralHint(
      document.querySelector('[data-slot="skills-catalog-card"] [data-skills-workspace-rebind-hint]'),
    )

    await act(async () => {
      useAppStore.setState({ settingsOpen: false })
      useAppStore.getState().setActiveView('bots')
    })
    await flush()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="capabilities"]')!.click()
    })
    await flush()
    assertNeutralHint(
      el.querySelector('[data-slot="bot-skills-strip"] [data-skills-workspace-rebind-hint]'),
    )
    assertNoErrorOrAutoRebind()

    // 2. Global-only skillManifests -> both views render global skill AND neutral muted hint
    await act(async () => {
      useAppStore.getState().openSettingsOnTab('skills')
    })
    await flush()
    await act(async () => {
      useAppStore.setState({ skillManifests: [globalSkill], toasts: [] })
    })
    await flush()
    expect(
      document.querySelector('[data-slot="skills-catalog-card"] [data-skill-manifest="global-lint"]'),
    ).not.toBeNull()
    assertNeutralHint(
      document.querySelector('[data-slot="skills-catalog-card"] [data-skills-workspace-rebind-hint]'),
    )

    await act(async () => {
      useAppStore.setState({ settingsOpen: false })
      useAppStore.getState().setActiveView('bots')
    })
    await flush()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="capabilities"]')!.click()
    })
    await flush()
    expect(
      el.querySelector('[data-slot="bot-skills-strip"] [data-bot-skill="global-lint"]'),
    ).not.toBeNull()
    assertNeutralHint(
      el.querySelector('[data-slot="bot-skills-strip"] [data-skills-workspace-rebind-hint]'),
    )
    assertNoErrorOrAutoRebind()

    // 3. Workspace-scoped skill present -> both views hide the hint
    await act(async () => {
      useAppStore.getState().openSettingsOnTab('skills')
    })
    await flush()
    await act(async () => {
      useAppStore.setState({ skillManifests: [globalSkill, workspaceSkill], toasts: [] })
    })
    await flush()
    expect(
      document.querySelector('[data-slot="skills-catalog-card"] [data-skill-manifest="workspace-deploy"]'),
    ).not.toBeNull()
    expect(
      document.querySelector('[data-slot="skills-catalog-card"] [data-skills-workspace-rebind-hint]'),
    ).toBeNull()

    await act(async () => {
      const wsScopeId =
        workspaceSkill.scope.kind === 'workspace' ? workspaceSkill.scope.workspace_scope_id : null
      useAppStore.setState((s) => ({
        settingsOpen: false,
        bots: wsScopeId
          ? s.bots.map((b) =>
              b.bot_id === s.selectedBotId || b.bot_id === s.bots[0]?.bot_id
                ? { ...b, default_workspace_id: wsScopeId }
                : b,
            )
          : s.bots,
      }))
      useAppStore.getState().setActiveView('bots')
    })
    await flush()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="capabilities"]')!.click()
    })
    await flush()
    await act(async () => {
      useAppStore.setState({ skillManifests: [globalSkill, workspaceSkill], toasts: [] })
    })
    await flush()
    expect(
      el.querySelector('[data-slot="bot-skills-strip"] [data-bot-skill="workspace-deploy"]'),
    ).not.toBeNull()
    expect(
      el.querySelector('[data-slot="bot-skills-strip"] [data-skills-workspace-rebind-hint]'),
    ).toBeNull()
    assertNoErrorOrAutoRebind()
  })

  it('W2-R2 #16 (B2d): Worktree Reclaim runs serial begin_quiesce -> tombstone_to_trash -> complete_reap with 0 Conflict, stops on mid-stage rejection, and resumes from quiescing', async () => {
    const el = await mountApp()
    const origCmd = demo.command.bind(demo)
    const cmdSpy = vi.spyOn(demo, 'command')
    const querySpy = vi.spyOn(demo, 'query')

    const activeSid = useAppStore.getState().activeSessionId!
    const gitScope = useAppStore.getState().boundWorkspaces.find((w) => w.kind === 'git_repo')!
    expect(gitScope.kind).toBe('git_repo')
    await act(async () => {
      await useAppStore.getState().bindWorkspace(activeSid, gitScope)
      useAppStore.getState().setSidecarOpen(true)
      useAppStore.getState().setSidecarTab('git')
    })
    await flush()

    const scopeId = gitScope.scope_id

    // Create a fresh active managed worktree
    const created = await useAppStore.getState().createManagedWorktree(scopeId, 'feat/reclaim-serial', 'main')
    expect(created).not.toBeNull()
    await flush()
    const wtId = created!.worktree_id

    // DemoTransport enforces daemon state-machine preconditions: skipping begin_quiesce rejects with conflict
    await expect(
      demo.command({ op: 'reclaim_managed_worktree', worktree_id: wtId, stage: 'tombstone_to_trash' }),
    ).rejects.toMatchObject({ code: 'conflict' })

    cmdSpy.mockClear()
    querySpy.mockClear()
    useAppStore.setState({ toasts: [] })

    // 1. UI Reclaim click on active isolated managed worktree -> strict 3-stage serial pipeline + list_worktrees refresh
    await act(async () => {
      el.querySelector<HTMLButtonElement>(`[data-worktree-reclaim-btn="${wtId}"]`)!.click()
    })
    await flush()

    const reclaimStages = cmdSpy.mock.calls
      .filter(([c]) => c.op === 'reclaim_managed_worktree' && c.worktree_id === wtId)
      .map(([c]) => (c.op === 'reclaim_managed_worktree' ? c.stage : null))
    expect(reclaimStages).toEqual(['begin_quiesce', 'tombstone_to_trash', 'complete_reap'])
    expect(
      querySpy.mock.calls.some(([q]) => q.op === 'list_worktrees' && q.workspace_scope_id === scopeId),
    ).toBe(true)
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
    expect(useAppStore.getState().reclaimingWorktreeIds[wtId]).toBeUndefined()
    expect(
      (useAppStore.getState().worktreesByScope[scopeId] ?? []).some((w) => w.worktree_id === wtId),
    ).toBe(false)

    // 2. Mid-stage rejection (rejected_gates_failed on tombstone_to_trash) stops immediately without complete_reap
    const created2 = await useAppStore.getState().createManagedWorktree(scopeId, 'feat/reclaim-stop', 'main')
    expect(created2).not.toBeNull()
    await flush()
    const wtId2 = created2!.worktree_id

    cmdSpy.mockImplementation(async (req) => {
      if (req.op === 'reclaim_managed_worktree' && req.worktree_id === wtId2 && req.stage === 'tombstone_to_trash') {
        return {
          op: 'worktree_reclaimed',
          worktree_id: wtId2,
          outcome: {
            kind: 'rejected_gates_failed',
            failures: [{ kind: 'pending_write_effects', count: 1 }],
          },
        }
      }
      return origCmd(req)
    })
    cmdSpy.mockClear()
    querySpy.mockClear()

    await act(async () => {
      await useAppStore.getState().reclaimManagedWorktree(wtId2, scopeId)
    })
    await flush()

    const midRejectStages = cmdSpy.mock.calls
      .filter(([c]) => c.op === 'reclaim_managed_worktree' && c.worktree_id === wtId2)
      .map(([c]) => (c.op === 'reclaim_managed_worktree' ? c.stage : null))
    expect(midRejectStages).toEqual(['begin_quiesce', 'tombstone_to_trash'])
    expect(
      querySpy.mock.calls.some(([q]) => q.op === 'list_worktrees' && q.workspace_scope_id === scopeId),
    ).toBe(true)
    const wt2After = (useAppStore.getState().worktreesByScope[scopeId] ?? []).find((w) => w.worktree_id === wtId2)
    expect(wt2After?.lifecycle.kind).toBe('quiescing')

    // 3. Starting from quiescing resumes strictly at tombstone_to_trash -> complete_reap
    cmdSpy.mockImplementation(origCmd)
    cmdSpy.mockClear()
    await act(async () => {
      await useAppStore.getState().reclaimManagedWorktree(wtId2, scopeId)
    })
    await flush()
    const resumeStages = cmdSpy.mock.calls
      .filter(([c]) => c.op === 'reclaim_managed_worktree' && c.worktree_id === wtId2)
      .map(([c]) => (c.op === 'reclaim_managed_worktree' ? c.stage : null))
    expect(resumeStages).toEqual(['tombstone_to_trash', 'complete_reap'])
  })

  it('W2-R2 #8 (B1b): navigateBrowser clears stale frame before dispatch, consumes daemon-produced frame with 0 capture_browser_frame calls & single PNG fetch, and leaves canvas empty on summary.frame=null', async () => {
    const createdUrls: string[] = []
    const revokedUrls: string[] = []
    let urlCounter = 0
    const origCreate = URL.createObjectURL
    const origRevoke = URL.revokeObjectURL
    URL.createObjectURL = vi.fn(() => {
      urlCounter += 1
      const u = `blob:hexagon-r2-nav-${urlCounter}`
      createdUrls.push(u)
      return u
    })
    URL.revokeObjectURL = vi.fn((u: string) => {
      revokedUrls.push(u)
    })

    try {
      await mountApp()
      const origCmd = demo.command.bind(demo)
      const origQuery = demo.query.bind(demo)
      const cmdSpy = vi.spyOn(demo, 'command')
      const querySpy = vi.spyOn(demo, 'query')

      await act(async () => {
        useAppStore.getState().setSidecarOpen(true)
      })
      await flush()

      const sid = useAppStore.getState().activeSessionId!
      const initialFrame = useAppStore.getState().browserFrame!
      const initialSeq = initialFrame.frame_id.sequence
      const initialBlobUrl = useAppStore.getState().browserFrameBlobUrl!
      expect(initialBlobUrl).toBe(createdUrls[0])

      // 1. Navigate where daemon auto-captures new frame -> pre-cleared before dispatch, 0 capture_browser_frame, single chunk fetch of new seq only
      let frameAtNavDispatch: unknown = 'unset'
      let blobAtNavDispatch: unknown = 'unset'
      cmdSpy.mockImplementationOnce(async (req) => {
        if (req.op === 'navigate_browser') {
          frameAtNavDispatch = useAppStore.getState().browserFrame
          blobAtNavDispatch = useAppStore.getState().browserFrameBlobUrl
        }
        return origCmd(req)
      })

      cmdSpy.mockClear()
      querySpy.mockClear()
      useAppStore.setState({ toasts: [] })

      await act(async () => {
        await useAppStore.getState().navigateBrowser(sid, { kind: 'navigate', url: 'https://example.test/after-nav' })
      })
      await flush()

      expect(frameAtNavDispatch).toBeNull()
      expect(blobAtNavDispatch).toBeNull()
      expect(revokedUrls).toContain(initialBlobUrl)
      expect(cmdSpy.mock.calls.some(([c]) => c.op === 'capture_browser_frame')).toBe(false)

      const newFrame = useAppStore.getState().browserFrame!
      expect(newFrame.frame_id.sequence).toBeGreaterThan(initialSeq)
      const fetchedSeqs = querySpy.mock.calls
        .filter(([q]) => q.op === 'read_browser_frame_chunk')
        .map(([q]) => (q.op === 'read_browser_frame_chunk' ? q.sequence : -1))
      expect(fetchedSeqs.length).toBeGreaterThan(0)
      expect(fetchedSeqs.every((seq) => seq === newFrame.frame_id.sequence)).toBe(true)
      // Verify single pass (offset 0 requested only once for the new frame)
      const offset0Calls = querySpy.mock.calls.filter(
        ([q]) => q.op === 'read_browser_frame_chunk' && q.sequence === newFrame.frame_id.sequence && q.offset === 0,
      )
      expect(offset0Calls).toHaveLength(1)

      // 2. Post-navigation auto-capture failure (BrowserNavigated with no embedded frame +
      // browser_status `{ state: 'ready', latest_frame: null, reason: 'capture_failed' }` + summary.frame === null)
      cmdSpy.mockImplementationOnce(async (req) => {
        if (req.op === 'navigate_browser') {
          demo.emitTestEvent('browser_status', {
            channel: 'browser_status',
            event: {
              session_id: req.session_id,
              state: 'ready',
              latest_frame: null,
              cleanup: null,
              reason: 'capture_failed',
              updated_at_ms: Date.now(),
            },
          })
          return {
            op: 'browser_navigated',
            session_id: req.session_id,
            viewport: { ...DEFAULT_BROWSER_VIEWPORT },
            outcome_unknown: false,
          }
        }
        return origCmd(req)
      })
      querySpy.mockImplementation(async (req) => {
        if (req.op === 'get_browser_frame_summary') {
          return {
            op: 'browser_frame_summary',
            session_id: req.session_id,
            state: 'ready',
            frame: null,
          }
        }
        return origQuery(req)
      })

      cmdSpy.mockClear()
      querySpy.mockClear()
      useAppStore.setState({ toasts: [] })

      await act(async () => {
        await useAppStore.getState().navigateBrowser(sid, { kind: 'reload' })
      })
      await flush()

      expect(useAppStore.getState().browserLifecycle).toBe('ready')
      expect(useAppStore.getState().browserFrame).toBeNull()
      expect(useAppStore.getState().browserFrameBlobUrl).toBeNull()
      expect(cmdSpy.mock.calls.some(([c]) => c.op === 'capture_browser_frame')).toBe(false)
      expect(querySpy.mock.calls.some(([q]) => q.op === 'read_browser_frame_chunk')).toBe(false)
      expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

      querySpy.mockImplementation(origQuery)
    } finally {
      URL.createObjectURL = origCreate
      URL.revokeObjectURL = origRevoke
    }
  })

  it('W2-R2 #13 (C6 + Addendum): same-gen Close dedup, preemptive browser_unavailable anti-resurrection, unknown_side_effect_in_flight probe & fail-closed Reopen', async () => {
    const el = await mountApp()
    const sid = useAppStore.getState().activeSessionId!
    const origSub = demo.subscribe.bind(demo)
    const origCmd = demo.command.bind(demo)
    const origQuery = demo.query.bind(demo)

    const subSpy = vi.spyOn(demo, 'subscribe')
    const cmdSpy = vi.spyOn(demo, 'command')
    const querySpy = vi.spyOn(demo, 'query')

    // Case 0 (UI integration): clicking Close button in BrowserCuaSidecar while Opening + unmount -> strictly 1 close_browser_session
    let rejectUiOpen!: (e: unknown) => void
    cmdSpy.mockImplementation(async (req) => {
      if (req.op === 'open_browser_session') {
        return new Promise((_, reject) => {
          rejectUiOpen = reject
        })
      }
      return origCmd(req)
    })
    cmdSpy.mockClear()
    useAppStore.setState({ toasts: [] })

    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
    })
    await vi.waitFor(() => {
      expect(cmdSpy.mock.calls.some(([c]) => c.op === 'open_browser_session')).toBe(true)
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-browser-close-btn]')!.click()
    })
    rejectUiOpen(
      new ProtocolErrorException({
        code: 'browser_unavailable',
        message: 'Cancelled on close',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    await flush()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(1)
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
    cmdSpy.mockImplementation(origCmd)

    // Case 1: Close BEFORE open_browser_session RPC is dispatched (while subscribe is pending) -> 0 Open, 0 Close
    let resolvePendingSub!: (h: Awaited<ReturnType<DemoTransport['subscribe']>>) => void
    subSpy.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolvePendingSub = resolve
        }),
    )

    cmdSpy.mockClear()
    const openBeforeClose = useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
    const gen1 = useAppStore.getState().browserAttemptGen
    await act(async () => {
      await useAppStore.getState().closeBrowserSession(sid, gen1)
      // Duplicate unmount/close with same gen is a no-op
      await useAppStore.getState().closeBrowserSession(sid, gen1)
    })
    const fakeSub = await origSub({ kind: 'browser_status', session_id: sid }, { onEvent: () => {} }, { sinceSeq: null })
    resolvePendingSub(fakeSub)
    await openBeforeClose
    await flush()

    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'open_browser_session')).toHaveLength(0)
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(0)
    expect(useAppStore.getState().browserLifecycle).toBe('closed')

    // Case 2: Close during Opening + unmount -> strictly 1 close_browser_session, cancelled Open rejection silenced
    let rejectOpen2!: (e: unknown) => void
    cmdSpy.mockImplementation(async (req) => {
      if (req.op === 'open_browser_session') {
        return new Promise((_, reject) => {
          rejectOpen2 = reject
        })
      }
      return origCmd(req)
    })
    cmdSpy.mockClear()
    useAppStore.setState({ toasts: [] })

    const open2 = useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
    await vi.waitFor(() => {
      expect(cmdSpy.mock.calls.some(([c]) => c.op === 'open_browser_session')).toBe(true)
    })
    const gen2 = useAppStore.getState().browserAttemptGen
    const close2a = useAppStore.getState().closeBrowserSession(sid)
    const close2b = useAppStore.getState().closeBrowserSession(sid, gen2)
    rejectOpen2(
      new ProtocolErrorException({
        code: 'browser_unavailable',
        message: 'Cancelled while opening',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    await Promise.all([open2, close2a, close2b])
    await flush()

    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(1)
    expect(useAppStore.getState().browserLastOpenError).toBeNull()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

    // Case 3: Anti-resurrection race — preemptive Close rejects with `browser_unavailable`,
    // late same-gen Open resolves `browser_session_opened` -> 1 fresh compensating Close runs,
    // and queued Reopen waits until compensating Close finishes (0 Conflict, stale gen unmount does NOT close new gen)
    let resolveOpen3!: (res: Awaited<ReturnType<DemoTransport['command']>>) => void
    let resolveCompClose!: (res: Awaited<ReturnType<DemoTransport['command']>>) => void
    const eventOrder: string[] = []
    let closeCallNum = 0
    let openCallNum = 0

    cmdSpy.mockImplementation(async (req) => {
      if (req.op === 'open_browser_session') {
        openCallNum += 1
        if (openCallNum === 1) {
          eventOrder.push('open1_dispatched')
          return new Promise((resolve) => {
            resolveOpen3 = resolve
          })
        }
        eventOrder.push('open2_dispatched')
        return origCmd(req)
      }
      if (req.op === 'close_browser_session') {
        closeCallNum += 1
        if (closeCallNum === 1) {
          eventOrder.push('close1_preemptive_unavailable')
          throw new ProtocolErrorException({
            code: 'browser_unavailable',
            message: 'Browser session not registered yet',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        if (closeCallNum === 2) {
          eventOrder.push('close2_compensating_dispatched')
          return new Promise((resolve) => {
            resolveCompClose = resolve
          })
        }
      }
      return origCmd(req)
    })

    cmdSpy.mockClear()
    const open3 = useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
    await vi.waitFor(() => {
      expect(eventOrder).toContain('open1_dispatched')
    })
    const gen3 = useAppStore.getState().browserAttemptGen

    // Close during Opening -> preemptive close rejects with `browser_unavailable`
    const close3 = useAppStore.getState().closeBrowserSession(sid)
    await vi.waitFor(() => {
      expect(eventOrder).toContain('close1_preemptive_unavailable')
    })
    expect(useAppStore.getState().browserClosingPending).toBe(true)

    // Queue a Reopen while teardown is still pending -> MUST wait behind compensating close
    const reopen4 = useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
    const gen4 = useAppStore.getState().browserAttemptGen
    expect(gen4).toBeGreaterThan(gen3)
    await flush()
    expect(eventOrder).not.toContain('open2_dispatched')

    // Late same-gen Open resolves -> triggers 1 fresh compensating Close
    resolveOpen3({
      op: 'browser_session_opened',
      session_id: sid,
      state: 'ready',
      viewport: { ...DEFAULT_BROWSER_VIEWPORT },
    })
    await vi.waitFor(() => {
      expect(eventOrder).toContain('close2_compensating_dispatched')
    })
    // Reopen MUST STILL wait until compensating Close settles
    expect(eventOrder).not.toContain('open2_dispatched')

    resolveCompClose({
      op: 'browser_session_closed',
      session_id: sid,
      state: 'closed',
      cleanup: 'confirmed',
    })
    await Promise.all([open3, close3, reopen4])
    await flush()

    expect(eventOrder).toEqual([
      'open1_dispatched',
      'close1_preemptive_unavailable',
      'close2_compensating_dispatched',
      'open2_dispatched',
    ])
    expect(useAppStore.getState().browserLifecycle).toBe('ready')
    expect(useAppStore.getState().browserClosingPending).toBe(false)

    // Stale gen3 unmount MUST NOT close gen4!
    cmdSpy.mockClear()
    await act(async () => {
      await useAppStore.getState().closeBrowserSession(sid, gen3)
    })
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(0)
    expect(useAppStore.getState().browserLifecycle).toBe('ready')

    // Case 4A: Close rejects with `unknown_side_effect_in_flight` -> read-only get_browser_frame_summary probe
    // returning `quarantined_cleanup_unconfirmed` blocks queued & subsequent Reopen fail-closed with 0 blind Close replays
    cmdSpy.mockImplementation(async (req) => {
      if (req.op === 'close_browser_session') {
        throw new ProtocolErrorException({
          code: 'unknown_side_effect_in_flight',
          message: 'Close transport timed out',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origCmd(req)
    })
    let probeState: 'quarantined_cleanup_unconfirmed' | 'closed' = 'quarantined_cleanup_unconfirmed'
    querySpy.mockImplementation(async (req) => {
      if (req.op === 'get_browser_frame_summary') {
        return {
          op: 'browser_frame_summary',
          session_id: req.session_id,
          state: probeState,
          frame: null,
        }
      }
      return origQuery(req)
    })

    cmdSpy.mockClear()
    querySpy.mockClear()

    const unknownClosePromise = useAppStore.getState().closeBrowserSession(sid)
    const blockedQueuedReopen = useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
    await Promise.all([unknownClosePromise, blockedQueuedReopen])
    await flush()

    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(1)
    expect(querySpy.mock.calls.some(([q]) => q.op === 'get_browser_frame_summary')).toBe(true)
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'open_browser_session')).toHaveLength(0)
    expect(useAppStore.getState().browserLifecycle).toBe('quarantined_cleanup_unconfirmed')
    expect(useAppStore.getState().browserClosingPending).toBe(false)

    // Subsequent Reopen while daemon still reports quarantined -> probes read-only, stays blocked fail-closed (0 Open, 0 Close)
    cmdSpy.mockClear()
    querySpy.mockClear()
    await act(async () => {
      await useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
    })
    await flush()
    expect(querySpy.mock.calls.filter(([q]) => q.op === 'get_browser_frame_summary')).toHaveLength(1)
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'open_browser_session')).toHaveLength(0)
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(0)
    expect(useAppStore.getState().browserLifecycle).toBe('quarantined_cleanup_unconfirmed')

    // Case 4B: Once read-only probe returns `closed`, recovery succeeds (both after unknown close and on subsequent Reopen)
    probeState = 'closed'
    cmdSpy.mockImplementation(origCmd)
    await act(async () => {
      await useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
    })
    await flush()
    expect(useAppStore.getState().browserLifecycle).toBe('ready')

    // Direct `unknown_side_effect_in_flight` -> probe returns `closed` -> recovers lifecycle to `closed`
    cmdSpy.mockImplementationOnce(async (req) => {
      if (req.op === 'close_browser_session') {
        throw new ProtocolErrorException({
          code: 'unknown_side_effect_in_flight',
          message: 'Unknown close receipt',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origCmd(req)
    })
    await act(async () => {
      await useAppStore.getState().closeBrowserSession(sid)
    })
    await flush()
    expect(useAppStore.getState().browserLifecycle).toBe('closed')
    expect(useAppStore.getState().browserClosingPending).toBe(false)

    // Case 5 (Addendum v2): unknown_side_effect_in_flight while open_browser_session is STILL pending
    // and pre-Open initial summary/status reports `{ state: 'closed', cleanup: null }`:
    // queued Reopen MUST wait until same-gen Open settles, MUST NOT trust initial pre-Open Closed,
    // and stays fail-closed when late Open resolves without confirmed cleanup.
    let resolvePendingOpen5!: (res: Awaited<ReturnType<DemoTransport['command']>>) => void
    let summaryState5: 'closed' | 'ready' | 'quarantined_cleanup_unconfirmed' = 'closed'
    cmdSpy.mockImplementation(async (req) => {
      if (req.op === 'open_browser_session') {
        return new Promise((resolve) => {
          resolvePendingOpen5 = resolve
        })
      }
      if (req.op === 'close_browser_session') {
        throw new ProtocolErrorException({
          code: 'unknown_side_effect_in_flight',
          message: 'Unknown close while open pending',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origCmd(req)
    })
    querySpy.mockImplementation(async (req) => {
      if (req.op === 'get_browser_frame_summary') {
        return {
          op: 'browser_frame_summary',
          session_id: req.session_id,
          state: summaryState5,
          frame: null,
        }
      }
      return origQuery(req)
    })

    cmdSpy.mockClear()
    querySpy.mockClear()

    const open5 = useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
    await vi.waitFor(() => {
      expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'open_browser_session')).toHaveLength(1)
    })
    // Initial pre-Open `browser_status` carries `state: 'closed', cleanup: null` -> MUST NOT count as confirmed cleanup
    demo.emitTestEvent('browser_status', {
      channel: 'browser_status',
      event: {
        session_id: sid,
        state: 'closed',
        latest_frame: null,
        cleanup: null,
        reason: null,
        updated_at_ms: Date.now(),
      },
    })

    const close5 = useAppStore.getState().closeBrowserSession(sid)
    const queuedReopen5 = useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
    await flush()

    // While same-gen open_browser_session is still pending:
    // - MUST NOT prematurely probe get_browser_frame_summary -> 'closed'
    // - MUST NOT release queued Reopen into a second open_browser_session
    expect(querySpy.mock.calls.filter(([q]) => q.op === 'get_browser_frame_summary')).toHaveLength(0)
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'open_browser_session')).toHaveLength(1)
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(1)

    // Now late same-gen Open settles `browser_session_opened` and daemon reports `quarantined_cleanup_unconfirmed`
    summaryState5 = 'quarantined_cleanup_unconfirmed'
    resolvePendingOpen5({
      op: 'browser_session_opened',
      session_id: sid,
      state: 'ready',
      viewport: { ...DEFAULT_BROWSER_VIEWPORT },
    })
    await Promise.all([open5, close5, queuedReopen5])
    await flush()

    // Post-settlement probe ran ONCE; 0 blind Close replays; queued Reopen stayed blocked fail-closed!
    expect(querySpy.mock.calls.filter(([q]) => q.op === 'get_browser_frame_summary')).toHaveLength(1)
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(1)
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'open_browser_session')).toHaveLength(1)
    expect(useAppStore.getState().browserLifecycle).toBe('quarantined_cleanup_unconfirmed')

    // Draining observation: reset via probe 'closed' -> open -> close with unknown_side_effect_in_flight,
    // and while draining receive `browser_status` `{ state: 'closed', cleanup: 'confirmed' }` -> recovers & releases Reopen
    summaryState5 = 'closed'
    cmdSpy.mockImplementation(origCmd)
    await act(async () => {
      await useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
    })
    await flush()
    expect(useAppStore.getState().browserLifecycle).toBe('ready')

    cmdSpy.mockImplementationOnce(async (req) => {
      if (req.op === 'close_browser_session') {
        demo.emitTestEvent('browser_status', {
          channel: 'browser_status',
          event: {
            session_id: sid,
            state: 'closed',
            latest_frame: null,
            cleanup: 'confirmed',
            reason: null,
            updated_at_ms: Date.now(),
          },
        })
        throw new ProtocolErrorException({
          code: 'unknown_side_effect_in_flight',
          message: 'Unknown receipt after confirmed stream event',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origCmd(req)
    })
    querySpy.mockClear()
    await act(async () => {
      await useAppStore.getState().closeBrowserSession(sid)
    })
    await flush()
    expect(useAppStore.getState().browserLifecycle).toBe('closed')
    expect(querySpy.mock.calls.filter(([q]) => q.op === 'get_browser_frame_summary')).toHaveLength(0)

    // Case 6 (Review follow-up): unknown_side_effect_in_flight where read-only get_browser_frame_summary
    // returns `'ready'` or `'closing'` MUST settle fail-closed to `'quarantined_cleanup_unconfirmed'`
    // (NEVER zombie `'ready'` or deadlocked `'closing'` with `browserSessionId: null`), 0 blind Close replays,
    // Reopen blocked fail-closed while non-`'closed'`, and cleanly recovers once probe returns `'closed'`.
    for (const nonClosedProbe of ['ready', 'closing'] as const) {
      cmdSpy.mockImplementation(origCmd)
      querySpy.mockImplementation(origQuery)
      await act(async () => {
        await useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
      })
      await flush()
      expect(useAppStore.getState().browserLifecycle).toBe('ready')

      let probe6State: 'ready' | 'closing' | 'closed' = nonClosedProbe
      cmdSpy.mockImplementation(async (req) => {
        if (req.op === 'close_browser_session') {
          throw new ProtocolErrorException({
            code: 'unknown_side_effect_in_flight',
            message: `Unknown close receipt while daemon still ${nonClosedProbe}`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        return origCmd(req)
      })
      querySpy.mockImplementation(async (req) => {
        if (req.op === 'get_browser_frame_summary') {
          return {
            op: 'browser_frame_summary',
            session_id: req.session_id,
            state: probe6State,
            frame: null,
          }
        }
        return origQuery(req)
      })

      cmdSpy.mockClear()
      querySpy.mockClear()
      await act(async () => {
        await useAppStore.getState().closeBrowserSession(sid)
      })
      await flush()

      expect(useAppStore.getState().browserLifecycle).toBe('quarantined_cleanup_unconfirmed')
      expect(useAppStore.getState().browserSessionId).toBeNull()
      expect(useAppStore.getState().browserClosingPending).toBe(false)
      expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(1)

      // Follow-up Reopen while probe still returns non-`'closed'` stays fail-closed (0 Open, 0 Close, no zombie/deadlock)
      cmdSpy.mockClear()
      querySpy.mockClear()
      await act(async () => {
        await useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
      })
      await flush()

      expect(querySpy.mock.calls.filter(([q]) => q.op === 'get_browser_frame_summary')).toHaveLength(1)
      expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'open_browser_session')).toHaveLength(0)
      expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(0)
      expect(useAppStore.getState().browserLifecycle).toBe('quarantined_cleanup_unconfirmed')
      expect(useAppStore.getState().browserSessionId).toBeNull()
      expect(useAppStore.getState().browserClosingPending).toBe(false)

      // Once probe reports `'closed'`, Reopen cleanly recovers
      probe6State = 'closed'
      cmdSpy.mockImplementation(origCmd)
      await act(async () => {
        await useAppStore.getState().openBrowserSession(sid, DEFAULT_BROWSER_VIEWPORT)
      })
      await flush()
      expect(useAppStore.getState().browserLifecycle).toBe('ready')
      expect(useAppStore.getState().browserSessionId).toBe(sid)

      await act(async () => {
        await useAppStore.getState().closeBrowserSession(sid)
      })
      await flush()
    }

    querySpy.mockImplementation(origQuery)
    cmdSpy.mockImplementation(origCmd)
  })

  it('W2-R2 #5 (A2b): neither ChatView workspace tooltip nor GlobalSettingsDialog debug workspace rows expose Scope ID, dir-, or git- hashes', async () => {
    const el = await mountApp()
    const activeSid = useAppStore.getState().activeSessionId!
    const gitScope = useAppStore.getState().boundWorkspaces.find((w) => w.kind === 'git_repo')!
    expect(gitScope.scope_id.startsWith('git-')).toBe(true)
    await act(async () => {
      await useAppStore.getState().bindWorkspace(activeSid, gitScope)
    })
    await flush()

    const wsCapsule = el.querySelector<HTMLButtonElement>('[data-workspace-capsule]')!
    await act(async () => {
      wsCapsule.focus()
    })
    const wsTooltip = await vi.waitFor(() => {
      const node = document.querySelector('[data-workspace-scope-tooltip]')
      if (!node) throw new Error('workspace tooltip not mounted')
      return node
    })
    expect(wsTooltip.textContent).toContain('hexagon-app')
    expect(wsTooltip.textContent).not.toContain('Scope ID')
    expect(wsTooltip.textContent).not.toContain('git-')
    expect(wsTooltip.textContent).not.toContain('dir-')

    await act(async () => {
      useAppStore.getState().setSettingsOpen(true)
    })
    await flush()

    const wsNameNodes = [...document.querySelectorAll<HTMLElement>('[data-debug-workspace-name]')]
    expect(wsNameNodes.length).toBeGreaterThan(0)
    for (const node of wsNameNodes) {
      const titleAttr = node.getAttribute('title') ?? ''
      expect(titleAttr.length).toBeGreaterThan(0)
      expect(titleAttr).not.toContain('Scope ID')
      expect(titleAttr).not.toMatch(/^(dir|git)-/)
      expect(node.textContent).not.toContain('Scope ID')
      expect(node.textContent).not.toMatch(/\b(dir|git)-[0-9a-f]{16,}/)
    }
  })

  it('W2-R2 #4 (PTY): submitting a new command clears stale exit-0 badge immediately, renders status_update badge while running, and shows new exit badge upon completion', async () => {
    const el = await mountApp()
    const origCmd = demo.command.bind(demo)
    const cmdSpy = vi.spyOn(demo, 'command')

    await act(async () => {
      useAppStore.getState().setPtyDrawerOpen(true)
      await useAppStore.getState().startPtySession({ cols: 100, rows: 24 })
    })
    await flush()

    // First command completes with exit 0
    await act(async () => {
      await useAppStore.getState().writePtyInput('echo first\n', 'standard')
    })
    await flush()

    const drawer = el.querySelector('[data-slot="pty-drawer"]')!
    expect(drawer.querySelector('[data-pty-exit-badge="0"]')).not.toBeNull()

    // Submit a second command whose write_pty_input stays pending -> stale exit-0 badge MUST vanish immediately
    let resolveWrite!: (res: Awaited<ReturnType<DemoTransport['command']>>) => void
    cmdSpy.mockImplementationOnce(async (req) => {
      if (req.op === 'write_pty_input') {
        return new Promise((resolve) => {
          resolveWrite = resolve
        })
      }
      return origCmd(req)
    })

    let writePromise!: Promise<boolean>
    await act(async () => {
      writePromise = useAppStore.getState().writePtyInput('sleep 10\n', 'standard')
    })
    expect(drawer.querySelector('[data-pty-exit-badge="0"]')).toBeNull()
    expect(drawer.querySelector('[data-pty-exit-badge]')).toBeNull()

    const ptyId = useAppStore.getState().ptySession!.pty_session_id
    resolveWrite({
      op: 'pty_input_accepted',
      pty_session_id: ptyId,
      accepted_bytes: 9,
      lane: 'standard',
    })
    await act(async () => {
      await writePromise
    })

    // Emit OSC 7501 status_update -> renders [data-pty-status-badge]
    await act(async () => {
      demo.emitPtyEvent(ptyId, {
        kind: 'osc7501',
        seq: 9001,
        event: {
          pty_session_id: ptyId,
          phase: 'status_update',
          status_text: 'Building project…',
          truncated: false,
          exit_code: null,
          command_label: 'sleep 10',
          duration_ms: null,
          observed_at_ms: Date.now(),
        },
      })
    })
    const statusBadge = drawer.querySelector('[data-pty-status-badge]')!
    expect(statusBadge).not.toBeNull()
    expect(statusBadge.textContent).toContain('Building project…')
    expect(drawer.querySelector('[data-pty-exit-badge]')).toBeNull()

    // Emit OSC 7501 command_completed -> replaces status badge with new exit badge
    await act(async () => {
      demo.emitPtyEvent(ptyId, {
        kind: 'osc7501',
        seq: 9002,
        event: {
          pty_session_id: ptyId,
          phase: 'command_completed',
          status_text: 'Failed',
          truncated: false,
          exit_code: 2,
          command_label: 'sleep 10',
          duration_ms: 420,
          observed_at_ms: Date.now(),
        },
      })
    })
    expect(drawer.querySelector('[data-pty-status-badge]')).toBeNull()
    expect(drawer.querySelector('[data-pty-exit-badge="2"]')).not.toBeNull()
  })
})
