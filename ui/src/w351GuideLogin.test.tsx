// W351-UI-GUIDE-LOGIN Regression Suite:
// 1. CLI/ACP EngineGuideDialog removes dead StartOAuthLogin / StartPtyLogin buttons & mounts BackendLoginTerminal
// 2. Tauri BackendLoginTerminal: listen-before-start, early buffering, 200-line ring buffer, strict https:// filter,
//    default-Cancel confirm + Escape precedence, hex_open_external_https({ href }), input + empty Enter ("\n"),
//    cleanup on close/unmount, exit -> probeAllBackends() auth success, rate_limited/busy, fail-closed missing bridge
// 3. Demo mode via demoBackendLogin.ts (zero demoTransport.ts changes)
// 4. saveWorkspaceFile unauthorized (no toast, preserves draft, triggers IdeEditorPane re-auth banner)
//    & bindWorkspace snapshot-missing fallback emits switch_workspace
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { AgentBackendStatus } from '@hexagon/protocol-ts'
import { EngineGuideDialog } from '@/components/engines/EngineGuideDialog'
import { BackendLoginTerminal } from '@/components/engines/BackendLoginTerminal'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ToastHost } from '@/components/ToastHost'
import { DemoTransport } from '@/transport/demoTransport'
import { TauriTransport, type TauriBridge } from '@/transport/tauriTransport'
import { ProtocolErrorException, type BackendLoginExitEvent, type BackendLoginOutputEvent } from '@/transport/client'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null

async function flush(ms = 0) {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, ms))
  })
}

async function mountNode(node: ReactNode) {
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  host?.remove()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(
      <TooltipProvider delayDuration={0}>
        {node}
        <ToastHost />
      </TooltipProvider>,
    )
  })
  return host
}

function setInputValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')!.set!
  setter.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

function makeCliBackend(overrides?: Partial<AgentBackendStatus>): AgentBackendStatus {
  return {
    backend_id: 'codex-acp',
    host_id: { kind: 'local_host' },
    display_name: 'Codex CLI',
    kind: 'cli',
    capabilities: {
      streaming: true,
      native_tools: true,
      mcp_injection: false,
      session_resume: false,
      multimodal_vision: false,
      exact_usage_tokens: false,
      quota_probe: false,
      cua_compatible: false,
      cancel_inflight: true,
    },
    orthogonal: {
      installation: { kind: 'available', resolved_path: '/opt/homebrew/bin/codex', version: '0.20.0' },
      auth: 'signed_out',
      protocol: { kind: 'cli' },
      driver_version: '0.20.0',
      privilege_boundary: 'local_user_privilege',
      inspected_at_ms: 1734000000000,
    },
    ui_status: { primary: 'unauthenticated', sub_badges: [] },
    available_models: ['default'],
    ...overrides,
  }
}

beforeEach(async () => {
  localStorage.clear()
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  vi.restoreAllMocks()
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  host?.remove()
  host = null
  document.body.innerHTML = ''
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    workspaceFilesByKey: {},
    workspaceFilesErrorByKey: {},
    ideOpenTabs: [],
    ideActivePath: null,
    ideContentByPath: {},
    ideDraftsByPath: {},
    ideShaByPath: {},
    ideConflictByPath: {},
    ideTruncatedByPath: {},
    ideSavingPath: null,
  })
})

describe('W351 Test 1: EngineGuideDialog CLI/ACP dead button removal & interactive login mount', () => {
  it('removes StartOAuthLogin & bare StartPtyLogin dead buttons, mounts BackendLoginTerminal, and preserves Keychain advanced flow', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()

    const target = makeCliBackend()
    const onClose = vi.fn()
    await mountNode(<EngineGuideDialog target={target} onClose={onClose} />)

    const dialog = document.querySelector('[data-slot="engine-guide-dialog"]')!
    expect(dialog).not.toBeNull()
    expect(dialog.querySelector('[data-guide-primary-flow="cli_acp"]')).not.toBeNull()
    expect(dialog.querySelector('[data-guide-oauth-btn]')).toBeNull()
    expect(dialog.querySelector('[data-guide-pty-btn]')).toBeNull()

    // Advanced options disclosure retains Keychain API Key flow with zero dead OAuth/PTY buttons
    expect(dialog.querySelector('[data-guide-credential-handle]')).toBeNull()
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-guide-advanced-toggle]')!.click()
    })
    expect(dialog.querySelector('[data-guide-oauth-btn]')).toBeNull()
    expect(dialog.querySelector('[data-guide-pty-btn]')).toBeNull()
    expect(dialog.querySelector('[data-guide-keychain-btn]')).not.toBeNull()
    expect(dialog.querySelector('[data-guide-credential-handle]')).not.toBeNull()

    // Single primary action opens BackendLoginTerminal inline
    const loginBtn = dialog.querySelector<HTMLButtonElement>('[data-guide-interactive-login-btn]')!
    expect(loginBtn).not.toBeNull()
    await act(async () => {
      loginBtn.click()
    })
    await flush(30)
    expect(dialog.querySelector('[data-slot="backend-login-terminal"]')).not.toBeNull()

    // Switching target to null unmounts BackendLoginTerminal cleanly
    await mountNode(<EngineGuideDialog target={null} onClose={onClose} />)
    expect(document.querySelector('[data-slot="backend-login-terminal"]')).toBeNull()
  })
})

describe('W351 Test 2: Tauri BackendLoginTerminal lifecycle, ring buffer, URL safety & probeAllBackends', () => {
  it('subscribes before start, flushes early frames, bounds 200 lines, filters URLs, confirms with Cancel focus & Escape, writes input/Enter, probes auth on exit, and cleans up', async () => {
    const callOrder: string[] = []
    const listeners = new Map<string, (ev: { payload: unknown }) => void>()
    const unlistenSpies = new Map<string, ReturnType<typeof vi.fn>>()
    let resolveStart!: (val: { session_id: string; backend_id: string }) => void
    const startGate = new Promise<{ session_id: string; backend_id: string }>((resolve) => {
      resolveStart = resolve
    })

    const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      callOrder.push(`invoke:${cmd}`)
      if (cmd === 'hex_backend_login_start') {
        expect(args).toEqual({ backendId: 'codex-acp' })
        return startGate
      }
      if (cmd === 'hex_backend_login_write') return undefined
      if (cmd === 'hex_backend_login_close') return undefined
      if (cmd === 'hex_open_external_https') return undefined
      return undefined
    })

    const listen = vi.fn(async (event: string, handler: (ev: { payload: unknown }) => void) => {
      callOrder.push(`listen:${event}`)
      listeners.set(event, handler)
      const unlisten = vi.fn(() => {
        if (listeners.get(event) === handler) listeners.delete(event)
      })
      unlistenSpies.set(event, unlisten)
      return unlisten
    })

    const bridge: TauriBridge = {
      invoke: invoke as TauriBridge['invoke'],
      listen: listen as TauriBridge['listen'],
    }
    const transport = new TauriTransport(bridge)
    await useAppStore.getState().setClient(transport)
    useAppStore.setState({ backends: [makeCliBackend()] })

    const authenticatedBackend = makeCliBackend({
      orthogonal: {
        installation: { kind: 'available', resolved_path: '/opt/homebrew/bin/codex', version: '0.20.0' },
        auth: 'authenticated',
        protocol: { kind: 'cli' },
        driver_version: '0.20.0',
        privilege_boundary: 'local_user_privilege',
        inspected_at_ms: 1734000001000,
      },
      ui_status: { primary: 'ready', sub_badges: [] },
    })
    const probeSpy = vi.fn(async () => {
      useAppStore.setState({ backends: [authenticatedBackend] })
      return [authenticatedBackend]
    })
    const origProbe = useAppStore.getState().probeAllBackends
    useAppStore.setState({ probeAllBackends: probeSpy })

    const onClose = vi.fn()
    await mountNode(<EngineGuideDialog target={makeCliBackend()} onClose={onClose} />)
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-guide-interactive-login-btn]')!.click()
    })
    await flush()

    // Subscribe MUST precede hex_backend_login_start
    const listenOutIdx = callOrder.indexOf('listen:hex://backend-login-output')
    const listenExitIdx = callOrder.indexOf('listen:hex://backend-login-exit')
    const startIdx = callOrder.indexOf('invoke:hex_backend_login_start')
    expect(listenOutIdx).toBeGreaterThanOrEqual(0)
    expect(listenExitIdx).toBeGreaterThanOrEqual(0)
    expect(startIdx).toBeGreaterThan(listenOutIdx)
    expect(startIdx).toBeGreaterThan(listenExitIdx)

    // Emit early output BEFORE start resolves -> buffered and flushed once start returns session_id
    const emitOutput = (payload: BackendLoginOutputEvent) => {
      listeners.get('hex://backend-login-output')?.({ payload })
    }
    const emitExit = (payload: BackendLoginExitEvent) => {
      listeners.get('hex://backend-login-exit')?.({ payload })
    }

    await act(async () => {
      emitOutput({
        session_id: 'sess-pty-1',
        backend_id: 'codex-acp',
        chunk: 'early-first-frame\n',
        urls: [
          'http://insecure.example/a',
          'javascript:alert(1)',
          'file:///etc/passwd',
          'data:text/html,hi',
          'https://user:pass@evil.example/x',
          'https://auth.codex.example/device?code=1234',
        ],
      })
      resolveStart({ session_id: 'sess-pty-1', backend_id: 'codex-acp' })
    })
    await flush()

    const outputPre = document.querySelector<HTMLPreElement>('[data-slot="backend-login-output"]')!
    expect(outputPre.textContent).toContain('early-first-frame')

    // Strict https:// filter: ONLY the single safe URL button is rendered
    const urlButtons = document.querySelectorAll<HTMLButtonElement>('[data-login-auth-url]')
    expect(urlButtons).toHaveLength(1)
    expect(urlButtons[0]!.getAttribute('data-login-auth-url')).toBe('https://auth.codex.example/device?code=1234')

    // Push 260 lines -> ring buffer keeps strictly <= 200 latest lines
    const bigChunk = Array.from({ length: 260 }, (_, i) => `line-${String(i + 1).padStart(3, '0')}`).join('\n')
    await act(async () => {
      emitOutput({ session_id: 'sess-pty-1', backend_id: 'codex-acp', chunk: bigChunk, urls: [] })
    })
    const renderedLines = outputPre.textContent!.split('\n')
    expect(renderedLines.length).toBeLessThanOrEqual(200)
    expect(renderedLines[0]).toBe('line-061')
    expect(renderedLines[renderedLines.length - 1]).toBe('line-260')

    // Click URL button -> confirmation bar appears with Cancel focused; Escape closes bar without closing dialog
    await act(async () => {
      urlButtons[0]!.click()
    })
    const confirmBar = document.querySelector('[data-slot="backend-login-url-confirm"]')!
    expect(confirmBar).not.toBeNull()
    expect(confirmBar.querySelector('[data-login-confirm-url]')!.textContent).toBe('https://auth.codex.example/device?code=1234')
    const cancelBtn = confirmBar.querySelector<HTMLButtonElement>('[data-login-confirm-cancel]')!
    expect(document.activeElement).toBe(cancelBtn)
    expect(invoke).not.toHaveBeenCalledWith('hex_open_external_https', expect.anything())

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    expect(document.querySelector('[data-slot="backend-login-url-confirm"]')).toBeNull()
    expect(document.querySelector('[data-slot="engine-guide-dialog"]')).not.toBeNull()
    expect(onClose).not.toHaveBeenCalled()

    // Re-open confirm bar and confirm -> invokes hex_open_external_https({ href })
    await act(async () => {
      urlButtons[0]!.click()
    })
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-login-confirm-open]')!.click()
    })
    await flush()
    expect(invoke).toHaveBeenCalledWith(
      'hex_open_external_https',
      {
        href: 'https://auth.codex.example/device?code=1234',
      },
      { headers: { 'X-Hexagon-Locale': expect.any(String) } },
    )

    // Empty Enter submits exact 1-byte "\n"
    const form = document.querySelector<HTMLFormElement>('[data-slot="backend-login-terminal"] form')!
    const input = form.querySelector<HTMLInputElement>('[data-login-input]')!
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    await flush()
    expect(invoke).toHaveBeenCalledWith(
      'hex_backend_login_write',
      {
        sessionId: 'sess-pty-1',
        input: '\n',
      },
      { headers: { 'X-Hexagon-Locale': expect.any(String) } },
    )

    // Non-empty device code sends `${input}\n` and clears input
    await act(async () => {
      setInputValue(input, 'DEV-9988')
    })
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    await flush()
    expect(invoke).toHaveBeenCalledWith(
      'hex_backend_login_write',
      {
        sessionId: 'sess-pty-1',
        input: 'DEV-9988\n',
      },
      { headers: { 'X-Hexagon-Locale': expect.any(String) } },
    )
    expect(input.value).toBe('')

    // Exit event triggers automatic probeAllBackends() and displays auth success banner
    await act(async () => {
      emitExit({ session_id: 'sess-pty-1', backend_id: 'codex-acp', reason: 'eof' })
    })
    await flush()
    expect(probeSpy).toHaveBeenCalledTimes(1)
    expect(document.querySelector('[data-slot="backend-login-success"]')).not.toBeNull()

    // Unmounting releases both event listeners
    await act(async () => {
      root?.unmount()
      root = null
    })
    expect(unlistenSpies.get('hex://backend-login-output')).toHaveBeenCalledTimes(1)
    expect(unlistenSpies.get('hex://backend-login-exit')).toHaveBeenCalledTimes(1)
    useAppStore.setState({ probeAllBackends: origProbe })
  })

  it('calls closeBackendLogin & unlisten on Cancel/unmount, handles rate_limited/busy, and fails closed when Tauri bridge lacks methods', async () => {
    const unlistenOut = vi.fn()
    const unlistenExit = vi.fn()
    const invoke = vi.fn(async (cmd: string) => {
      if (cmd === 'hex_backend_login_start') return { session_id: 'sess-active-2', backend_id: 'claude-code' }
      return undefined
    })
    const listen = vi.fn(async (event: string) =>
      event === 'hex://backend-login-output' ? unlistenOut : unlistenExit,
    )
    const transport = new TauriTransport({
      invoke: invoke as TauriBridge['invoke'],
      listen: listen as TauriBridge['listen'],
    })
    await useAppStore.getState().setClient(transport)

    const onClose = vi.fn()
    await mountNode(<BackendLoginTerminal backendId="claude-code" displayName="Claude Code" onClose={onClose} />)
    await flush()

    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-login-cancel-close]')!.click()
    })
    await flush()
    expect(invoke).toHaveBeenCalledWith(
      'hex_backend_login_close',
      { sessionId: 'sess-active-2' },
      { headers: { 'X-Hexagon-Locale': expect.any(String) } },
    )
    expect(unlistenOut).toHaveBeenCalledTimes(1)
    expect(unlistenExit).toHaveBeenCalledTimes(1)
    expect(onClose).toHaveBeenCalledTimes(1)

    // Unmount before swapping store client so zero React state updates fire outside act(...)
    await act(async () => {
      root?.unmount()
      root = null
    })

    // rate_limited rejection shows friendly busy error notice
    const busyTransport = new TauriTransport({
      invoke: vi.fn(async (cmd: string) => {
        if (cmd === 'hex_backend_login_start') {
          throw new ProtocolErrorException({
            code: 'rate_limited',
            message: 'Another login session is active',
            retryable: true,
            recovery_action: { kind: 'retry' },
          })
        }
        return undefined
      }) as TauriBridge['invoke'],
      listen: vi.fn(async () => vi.fn()) as TauriBridge['listen'],
    })
    await useAppStore.getState().setClient(busyTransport)
    await mountNode(<BackendLoginTerminal backendId="claude-code" displayName="Claude Code" onClose={vi.fn()} />)
    await flush()
    const busyErr = document.querySelector('[data-slot="backend-login-error"]')!
    expect(busyErr).not.toBeNull()
    expect(busyErr.textContent).toContain('Another interactive login session is already running')

    await act(async () => {
      root?.unmount()
      root = null
    })

    // Missing Tauri native methods -> strict fail-closed (NEVER falls back to Demo simulator)
    const partialTauriClient = Object.assign(Object.create(Object.getPrototypeOf(busyTransport)), busyTransport, {
      mode: 'tauri' as const,
      startBackendLogin: undefined,
      writeBackendLogin: undefined,
      closeBackendLogin: undefined,
      subscribeBackendLoginEvents: undefined,
      dispose: async () => {},
    })
    await useAppStore.getState().setClient(partialTauriClient)
    await mountNode(<BackendLoginTerminal backendId="claude-code" displayName="Claude Code" onClose={vi.fn()} />)
    await flush()
    expect(document.querySelector('[data-slot="backend-login-error"]')).not.toBeNull()
    expect(document.querySelector('[data-slot="backend-login-output"]')!.textContent).not.toContain('[demo]')
  })

  it('closes late-resolving start session without entering running state when Cancel is clicked while start is in-flight', async () => {
    const unlistenOut = vi.fn()
    const unlistenExit = vi.fn()
    let resolveStart!: (val: { session_id: string; backend_id: string }) => void
    const startGate = new Promise<{ session_id: string; backend_id: string }>((resolve) => {
      resolveStart = resolve
    })
    const invoke = vi.fn(async (cmd: string) => {
      if (cmd === 'hex_backend_login_start') return startGate
      return undefined
    })
    const listen = vi.fn(async (event: string) =>
      event === 'hex://backend-login-output' ? unlistenOut : unlistenExit,
    )
    const transport = new TauriTransport({
      invoke: invoke as TauriBridge['invoke'],
      listen: listen as TauriBridge['listen'],
    })
    await useAppStore.getState().setClient(transport)

    // Keep component mounted when onClose fires to verify generation guard independent of unmount.
    const onClose = vi.fn()
    await mountNode(<BackendLoginTerminal backendId="claude-code" displayName="Claude Code" onClose={onClose} />)
    await flush()

    // Click Cancel & Close while hex_backend_login_start is still pending.
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-login-cancel-close]')!.click()
    })
    expect(onClose).toHaveBeenCalledTimes(1)

    // Now resolve start late -> MUST immediately close the leaked session and NEVER enter running state.
    await act(async () => {
      resolveStart({ session_id: 'sess-late-3', backend_id: 'claude-code' })
    })
    await flush()

    expect(invoke).toHaveBeenCalledWith(
      'hex_backend_login_close',
      { sessionId: 'sess-late-3' },
      { headers: { 'X-Hexagon-Locale': expect.any(String) } },
    )
    expect(unlistenOut).toHaveBeenCalledTimes(1)
    expect(unlistenExit).toHaveBeenCalledTimes(1)
    expect(document.querySelector('[data-login-input]')?.hasAttribute('disabled')).toBe(true)
  })
})

describe('W351 Test 3: Demo mode offline interactive login via demoBackendLogin.ts', () => {
  it('streams demo output, simulates external HTTPS confirmation without window.open, echoes input, and probes on exit', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()

    const openSpy = vi.spyOn(window, 'open').mockImplementation(() => null)
    const origProbe = useAppStore.getState().probeAllBackends
    const probeSpy = vi.fn(origProbe)
    useAppStore.setState({ probeAllBackends: probeSpy })

    await mountNode(<EngineGuideDialog target={makeCliBackend()} onClose={vi.fn()} />)
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-guide-interactive-login-btn]')!.click()
    })
    await flush(40)

    const output = document.querySelector('[data-slot="backend-login-output"]')!
    expect(output.textContent).toContain('[demo]')
    const urlBtn = document.querySelector<HTMLButtonElement>('[data-login-auth-url]')!
    expect(urlBtn).not.toBeNull()

    // Confirm URL in demo mode shows simulation notice and NEVER calls window.open
    await act(async () => {
      urlBtn.click()
    })
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-login-confirm-open]')!.click()
    })
    await flush()
    expect(openSpy).not.toHaveBeenCalled()
    expect(document.querySelector('[data-slot="backend-login-url-notice"]')).not.toBeNull()

    // Send confirmation input -> completes session and invokes probeAllBackends
    const form = document.querySelector<HTMLFormElement>('[data-slot="backend-login-terminal"] form')!
    const input = form.querySelector<HTMLInputElement>('[data-login-input]')!
    await act(async () => {
      setInputValue(input, 'HX-DEMO-2026')
    })
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    await flush(60)
    expect(output.textContent).toContain('Session complete')
    expect(probeSpy).toHaveBeenCalled()
    useAppStore.setState({ probeAllBackends: origProbe })
  })
})

describe('W351 Test 4: Store slice hardening (saveWorkspaceFile unauthorized & bindWorkspace snapshot fallback)', () => {
  it('saveWorkspaceFile on unauthorized suppresses error toast, preserves user draft, writes root unauthorized error, and shows IdeEditorPane re-auth banner', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()

    const sessionId = useAppStore.getState().activeSessionId!
    const scope = {
      kind: 'directory' as const,
      scope_id: 'dir-w351-test-scope',
      dir_hash: 'b'.repeat(64),
      display_name: 'demo-repo',
    }
    const baseSession = useAppStore.getState().sessions.find((s) => s.session_id === sessionId)!
    const boundSummary = { ...baseSession, workspace: scope }

    useAppStore.setState((s) => ({
      sessions: s.sessions.map((x) => (x.session_id === sessionId ? boundSummary : x)),
      snapshots: {
        ...s.snapshots,
        [sessionId]: {
          ...(s.snapshots[sessionId] ?? {
            from_seq: 0,
            head_seq: 0,
            truncated: false,
            entries: [],
            active_turns: [],
            active_cua: null,
          }),
          summary: boundSummary,
        },
      },
      workspaceFilesByKey: { [`${scope.scope_id}:`]: [] },
      workspaceFilesErrorByKey: {},
      ideOpenTabs: ['src/app.ts'],
      ideActivePath: 'src/app.ts',
      ideContentByPath: { 'src/app.ts': 'const v = 1\n' },
      ideDraftsByPath: { 'src/app.ts': 'const v = 2 // unsaved draft\n' },
      ideShaByPath: { 'src/app.ts': 'a'.repeat(64) },
      ideTruncatedByPath: { 'src/app.ts': false },
      toasts: [],
    }))

    // Stub list_workspace_files to return empty ok so IdeEditorPane mount does not clobber state,
    // and stub write_workspace_file to reject with unauthorized.
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_workspace_files') {
        return { op: 'workspace_files', scope_id: req.scope_id, entries: [] }
      }
      return origQuery(req)
    })
    const origCommand = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'write_workspace_file') {
        throw new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Workspace directory authorization expired',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origCommand(req)
    })

    await mountNode(<IdeEditorPane />)
    await flush()

    let status: 'saved' | 'conflict' | 'failed' = 'saved'
    await act(async () => {
      status = await useAppStore.getState().saveWorkspaceFile(sessionId, scope.scope_id, 'src/app.ts')
    })
    await flush()

    expect(status).toBe('failed')
    expect(useAppStore.getState().ideSavingPath).toBeNull()
    expect(useAppStore.getState().toasts.filter((toast) => toast.tone === 'err')).toHaveLength(0)
    expect(useAppStore.getState().ideDraftsByPath['src/app.ts']).toBe('const v = 2 // unsaved draft\n')
    expect(useAppStore.getState().workspaceFilesErrorByKey[`${scope.scope_id}:`]?.code).toBe('unauthorized')

    const reauthBanner = document.querySelector('[data-slot="ide-reauthorize-card"][data-ide-error-code="unauthorized"]')
    expect(reauthBanner).not.toBeNull()
    expect(reauthBanner!.querySelector('[data-ide-reauthorize-btn]')).not.toBeNull()
  })

  it('bindWorkspace emits switch_workspace when snapshot is unhydrated but sessions list already holds a bound workspace', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()

    const sessionId = useAppStore.getState().activeSessionId!
    const existingScope = {
      kind: 'directory' as const,
      scope_id: 'dir-existing-bound',
      dir_hash: 'c'.repeat(64),
      display_name: 'repo-a',
    }
    const nextScope = {
      kind: 'directory' as const,
      scope_id: 'dir-next-bound',
      dir_hash: 'd'.repeat(64),
      display_name: 'repo-b',
    }
    const baseSession = useAppStore.getState().sessions.find((s) => s.session_id === sessionId)!
    const nextSnapshots = { ...useAppStore.getState().snapshots }
    delete nextSnapshots[sessionId]

    useAppStore.setState((s) => ({
      sessions: s.sessions.map((x) => (x.session_id === sessionId ? { ...baseSession, workspace: existingScope } : x)),
      snapshots: nextSnapshots,
      boundWorkspaces: [existingScope, nextScope],
      boundWorkspacesLoaded: true,
    }))

    const cmdSpy = vi.spyOn(demo, 'command').mockResolvedValue({
      op: 'workspace_updated',
      session_id: sessionId,
      workspace: nextScope,
      seq: 1,
    })

    await useAppStore.getState().bindWorkspace(sessionId, nextScope)
    expect(cmdSpy).toHaveBeenCalledWith({
      op: 'switch_workspace',
      session_id: sessionId,
      workspace: nextScope,
    })
  })
})
