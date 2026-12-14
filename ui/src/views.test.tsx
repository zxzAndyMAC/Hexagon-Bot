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
import { makeDemoWorkspaceFromPath, SHA256_HEX_RE, WORKSPACE_SCOPE_ID_RE } from '@/lib/workspaceScope'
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
  useAppStore.setState({
    toasts: [],
    confirmReq: null,
    sidecarOpen: false,
    settingsOpen: false,
    sidebarCollapsed: false,
    hostAlert: null,
    lastCuaStopAck: null,
    lastCuaStopSource: null,
    activeView: 'chat',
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

  it('displays all four CuaEmergencyStopAck outcomes (draining, stopped, quarantined, rejected) with scope and affected count in CuaStatusCapsule & BrowserCuaSidecar', async () => {
    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setSidecarOpen(true)
    })

    // 1. Draining: NEVER marks paused/aborted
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
    expect(el.querySelectorAll('[data-cua-stop-outcome="draining"]').length).toBeGreaterThanOrEqual(2) // capsule + sidecar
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
    expect(el.querySelector('[data-cua-state="paused_for_decision"]')).toBeNull()
    expect(el.querySelectorAll('[data-cua-stop-outcome="quarantined"]').length).toBeGreaterThanOrEqual(2)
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
    expect(el.querySelectorAll('[data-cua-stop-outcome="rejected"]').length).toBeGreaterThanOrEqual(2)
    expect(el.querySelector('[data-cua-error]')).not.toBeNull()
    expect(el.querySelector('[data-sidecar-cua-error]')).not.toBeNull()
    expect(el.querySelector('[data-cua-live]')!.textContent).toContain('Policy denied emergency stop')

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
    expect(el.querySelectorAll('[data-cua-stop-outcome="stopped"]').length).toBeGreaterThanOrEqual(2)
    expect(el.querySelector('[data-slot="sidecar-cua-bar"] [data-cua-stop-scope-label]')!.textContent).toContain('Current session only')
  })
})

describe('D20 Global Settings Debug Logging UI, WorkspaceScope Format & /demo 429 Drill', () => {
  it('hot-toggles debug logging with bottom-left badge, clears per-workspace/all using workspace_scope_id, and exports redacted bundle with Toast path', async () => {
    const el = await mountApp()
    const cmdSpy = vi.spyOn(demo, 'command')

    // Initially debug logging is off -> bottom-left indicator MUST NOT exist
    expect(el.querySelector('[data-slot="debug-log-indicator"]')).toBeNull()

    // Collapse sidebar to 56px rail -> Settings button still accessible!
    await act(async () => {
      useAppStore.getState().setSidebarCollapsed(true)
    })
    const settingsBtn = el.querySelector<HTMLButtonElement>('[data-open-settings-btn]')!
    expect(settingsBtn).not.toBeNull()

    // Open Global Settings dialog
    await act(async () => {
      settingsBtn.click()
    })
    await flush()

    const dialog = document.querySelector('[data-slot="global-settings-dialog"]')!
    expect(dialog).not.toBeNull()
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
