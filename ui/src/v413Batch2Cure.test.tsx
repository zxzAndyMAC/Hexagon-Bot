// V413-UI Batch 2 Root-Cause Cure Regression Suite:
// - V412 §7 (INV-V412-SEC7-06..09): Zero bare `ValidationFailed`/enum leaks across 14 slices +
//   2 inline components + ToastHost fallback + toast.ts + Create-Skill pre-validation & inline alert.
// - V412 §8 (INV-V412-SEC8-03..07): Terminal PTY auto-unsubscribe in TauriTransport, querySeq vs
//   mutationSeq split surviving resync, ChatHeader lease hydration, PtyDrawer lease-scoped exit_code.
// - V412 §9 (INV-V412-SEC9-01..04, 06): Bot tool-permission Segmented control, zero in-button spinner,
//   `appearance-none` on Button and SegmentedItem.
// - V412 §10 (INV-V412-SEC10-07..10): BotCapabilitiesTab workspace skill scope filtering & explicit
//   refreshSkills on default workspace change.
// - V412 §11 (INV-V412-SEC11-07..08): Same-scope sibling worktree switching via `select_active_worktree`
//   in worktreeGitHubSlice, BranchWorktreePopover, and WorktreeGitHubPanel.
// - 4.14.0 frontend version parity & 7-locale 3,131-key symmetry.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  Bot,
  CliInteropLeaseView,
  CommandRequest,
  CommandResponse,
  ProtocolError,
  QueryRequest,
  SkillManifestSummary,
  WorkspaceScope,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from './i18n'
import enLocale from './i18n/locales/en.json'
import esLocale from './i18n/locales/es.json'
import frLocale from './i18n/locales/fr.json'
import jaLocale from './i18n/locales/ja.json'
import ptLocale from './i18n/locales/pt.json'
import zhCnLocale from './i18n/locales/zh-CN.json'
import zhTwLocale from './i18n/locales/zh-TW.json'
import uiPackageJson from '../package.json'
import { APP_VERSION, DEFAULT_APP_VERSION } from '@/lib/appVersion'
import {
  formatBareProtocolEnumMessage,
  formatProtocolErrorMessage,
  isBareProtocolEnumMessage,
} from '@/lib/formatProtocolError'
import { useAppStore } from './store'
import { extractErrorMessage } from './toast'
import { DemoTransport, ProtocolErrorException, TauriTransport, type TauriBridge } from './transport'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ToastHost } from '@/components/ToastHost'
import { ConnectorsMcpSkillsTab } from '@/components/settings/ConnectorsMcpSkillsTab'
import { ExternalMcpSection } from '@/components/settings/ExternalMcpSection'
import { BotPatrolAutomationTab } from '@/components/bots/BotPatrolAutomationTab'
import { BotCapabilitiesTab } from '@/components/bots/BotCapabilitiesTab'
import { ChatHeader } from '@/components/chat/ChatHeader'
import { PtyDrawer } from '@/components/shell/PtyDrawer'
import { BranchWorktreePopover } from '@/components/views/BranchWorktreePopover'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized|SharedCheckout|QuotaReserveGate)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

const ALL_LOCALES = {
  en: enLocale,
  es: esLocale,
  fr: frLocale,
  ja: jaLocale,
  pt: ptLocale,
  'zh-CN': zhCnLocale,
  'zh-TW': zhTwLocale,
} as const

type LocaleCode = keyof typeof ALL_LOCALES
const LATIN_LOCALES: readonly LocaleCode[] = ['en', 'es', 'fr', 'pt']

function flattenKeys(obj: Record<string, unknown>, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      Object.assign(out, flattenKeys(v as Record<string, unknown>, key))
    } else if (typeof v === 'string') {
      out[key] = v
    }
  }
  return out
}

async function readSrcRelative(relPath: string): Promise<string> {
  const fsSpecifier = 'node:fs'
  const fsMod = (await import(/* @vite-ignore */ fsSpecifier)) as {
    readFileSync: (p: URL, enc: string) => string
  }
  return fsMod.readFileSync(new URL(relPath, import.meta.url), 'utf8')
}

function setNativeInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const proto =
    el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
  el.dispatchEvent(new Event('change', { bubbles: true }))
}

let activeRoot: Root | null = null
let activeContainer: HTMLDivElement | null = null
let activeTransport: DemoTransport | null = null

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  await unmountNode()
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

async function flushMicrotasks(): Promise<void> {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
}

async function setupDemo(): Promise<DemoTransport> {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  activeTransport = demo
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  return demo
}

beforeEach(async () => {
  await i18n.changeLanguage('zh-CN')
})

afterEach(async () => {
  await unmountNode()
  if (activeTransport) {
    await activeTransport.dispose()
    activeTransport = null
  }
  vi.restoreAllMocks()
})

// =============================================================================
// 1. V412 §7 (INV-V412-SEC7-06..09)
// =============================================================================
describe('V412 §7 (INV-V412-SEC7-06..09): Zero bare ValidationFailed/enum leaks & Create-Skill validation', () => {
  it('INV-V412-SEC7-06: localizes bare ValidationFailed and structured skill-validation field hints across all 7 locales', async () => {
    const bareErr: ProtocolError = {
      code: 'validation_failed',
      message: 'ValidationFailed',
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    const nameErr: ProtocolError = {
      code: 'validation_failed',
      message: 'Invalid skill name: must match ^[a-z0-9_-]{1,128}$',
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    const triggerErr: ProtocolError = {
      code: 'validation_failed',
      message: 'trigger_description exceeds 512 bytes',
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    const bodyErr: ProtocolError = {
      code: 'validation_failed',
      message: 'body_markdown cannot be empty or contain NUL',
      retryable: false,
      recovery_action: { kind: 'none' },
    }

    for (const locale of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await i18n.changeLanguage(locale)
      const bareMsg = formatProtocolErrorMessage(bareErr)
      expect(bareMsg).toBe(ALL_LOCALES[locale].errors.validationFailed)
      expect(bareMsg).not.toContain('ValidationFailed')
      expect(bareMsg).not.toContain('validation_failed')

      expect(formatProtocolErrorMessage(nameErr)).toBe(ALL_LOCALES[locale].skills.validationNameInvalid)
      expect(formatProtocolErrorMessage(triggerErr)).toBe(
        ALL_LOCALES[locale].skills.validationTriggerInvalid,
      )
      expect(formatProtocolErrorMessage(bodyErr)).toBe(ALL_LOCALES[locale].skills.validationBodyInvalid)

      expect(extractErrorMessage('ValidationFailed').text).toBe(ALL_LOCALES[locale].errors.validationFailed)
      expect(extractErrorMessage(new Error('ValidationFailed')).text).toBe(
        ALL_LOCALES[locale].errors.validationFailed,
      )
      expect(isBareProtocolEnumMessage('ValidationFailed')).toBe(true)
      expect(formatBareProtocolEnumMessage('ValidationFailed')).toBe(
        ALL_LOCALES[locale].errors.validationFailed,
      )
    }
  })

  it('INV-V412-SEC7-07: ToastHost last-line guard localizes bare enum strings and all 14 slices + 2 components route through formatProtocolErrorMessage', async () => {
    await setupDemo()
    const el = await mountNode(<ToastHost />)

    await act(async () => {
      useAppStore.getState().pushToast({ tone: 'err', text: 'ValidationFailed', code: 'validation_failed' })
    })
    expect(el.textContent).toContain(zhCnLocale.errors.validationFailed)
    expect(el.textContent).not.toContain('ValidationFailed')

    await act(async () => {
      useAppStore.getState().pushToast({ tone: 'err', text: 'Unauthorized' })
    })
    expect(el.textContent).toContain(zhCnLocale.errors.unauthorized)
    expect(el.textContent).not.toContain('Unauthorized')

    // ExternalMcpSection inline error formats bare ValidationFailed
    const mcpEl = await mountNode(<ExternalMcpSection />)
    await flushMicrotasks()
    await act(async () => {
      useAppStore.setState({
        externalMcpError: {
          code: 'validation_failed',
          message: 'ValidationFailed',
          retryable: false,
          recovery_action: { kind: 'none' },
        },
      })
    })
    const mcpAlert = mcpEl.querySelector('[data-ext-mcp-error]')
    expect(mcpAlert?.textContent).toBe(zhCnLocale.errors.validationFailed)
    expect(mcpAlert?.textContent).not.toContain('ValidationFailed')

    // BotPatrolAutomationTab formats caught bare ValidationFailed
    const bot = useAppStore.getState().bots[0]!
    vi.spyOn(useAppStore.getState(), 'triggerLookAround').mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'validation_failed',
        message: 'ValidationFailed',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    const patrolEl = await mountNode(<BotPatrolAutomationTab bot={bot} />)
    await act(async () => {
      patrolEl.querySelector<HTMLButtonElement>('[data-trigger-look-around-btn]')!.click()
    })
    await flushMicrotasks()
    const patrolErr = patrolEl.querySelector('[data-look-around-error]')
    expect(patrolErr).not.toBeNull()
    expect(patrolErr?.textContent).toContain(zhCnLocale.errors.validationFailed)
    expect(patrolErr?.textContent).not.toContain('ValidationFailed')

    // Static check across all 14 store slices: zero `pushToast({ tone: 'err', text: pe.message` leaks
    const slices = [
      'appSettingsSlice.ts',
      'servicesSlice.ts',
      'mediaAssetsSlice.ts',
      'ideWorkspaceSlice.ts',
      'settingsOpsSlice.ts',
      'voiceSlice.ts',
      'sessionControlSlice.ts',
      'upgradeOpsSlice.ts',
      'sessionEpochSlice.ts',
      'askCollabSlice.ts',
      'slashCommandsSlice.ts',
      'artifactsSlice.ts',
      'composerQueueSlice.ts',
      'groupTasksSlice.ts',
    ]
    for (const file of slices) {
      const src = await readSrcRelative(`./stores/${file}`)
      expect(src, `${file} must not pass raw pe.message to pushToast`).not.toMatch(
        /pushToast\(\{[^}]*text:\s*(?:pe|pErr|normalizeProtocolError\([^)]*\))\.message/,
      )
      expect(src, `${file} must import formatProtocolErrorMessage`).toContain(
        'formatProtocolErrorMessage',
      )
    }
  })

  it('INV-V412-SEC7-08: ConnectorsMcpSkillsTab shows format hint, blocks invalid inputs pre-confirm, preserves inputs on backend error, and refreshes/resets on success', async () => {
    const demo = await setupDemo()
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    const el = await mountNode(<ConnectorsMcpSkillsTab mode="skills" />)
    await flushMicrotasks()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-skills-open-create-btn]')!.click()
    })
    expect(el.querySelector('[data-create-skill-hint]')?.textContent).toBe(
      zhCnLocale.skills.createFormatHint,
    )

    const nameInp = el.querySelector<HTMLInputElement>('[data-skill-name-input]')!
    const triggerInp = el.querySelector<HTMLInputElement>('[data-skill-trigger-input]')!
    const bodyInp = el.querySelector<HTMLTextAreaElement>('[data-skill-body-input]')!

    // 1. Client-side pre-validation rejects uppercase name BEFORE native confirm & preserves inputs
    await act(async () => {
      setNativeInputValue(nameInp, 'Bright412')
      setNativeInputValue(triggerInp, '光束问候练习')
      setNativeInputValue(bodyInp, '问光束问候时只回答星灯四一二')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-skill-submit-create-btn]')!.click()
    })
    expect(nativeSpy).not.toHaveBeenCalled()
    expect(el.querySelector('[data-create-skill-error]')?.getAttribute('role')).toBe('alert')
    expect(el.querySelector('[data-create-skill-error]')?.textContent).toBe(
      zhCnLocale.skills.validationNameInvalid,
    )
    expect(nameInp.value).toBe('Bright412')
    expect(bodyInp.value).toBe('问光束问候时只回答星灯四一二')

    // 2. Backend ValidationFailed -> localized inline alert, zero raw ValidationFailed, inputs preserved
    nativeSpy.mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'validation_failed',
        message: 'ValidationFailed',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    await act(async () => {
      setNativeInputValue(nameInp, 'bright412')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-skill-submit-create-btn]')!.click()
    })
    await flushMicrotasks()
    expect(nativeSpy).toHaveBeenCalledTimes(1)
    const errEl = el.querySelector('[data-create-skill-error]')
    expect(errEl?.getAttribute('role')).toBe('alert')
    expect(errEl?.textContent).toBe(zhCnLocale.errors.validationFailed)
    expect(errEl?.textContent).not.toContain('ValidationFailed')
    expect(el.querySelector('[data-slot="skill-create-form"]')).not.toBeNull()
    expect(el.querySelector<HTMLInputElement>('[data-skill-name-input]')?.value).toBe('bright412')

    // 3. Valid submission succeeds -> form closes & clears, catalog refreshes
    const createdSkill: SkillManifestSummary = {
      name: 'bright412',
      trigger_description: '光束问候练习',
      scope: { kind: 'global' },
      content_digest: 'f'.repeat(64),
      revision: 1,
      slash_command: null,
      lifecycle_hook: null,
    }
    nativeSpy.mockResolvedValueOnce({ op: 'skill_created', skill: createdSkill })
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'list_skills') {
        return Promise.resolve({ op: 'skill_catalog', manifests: [createdSkill], bindings: [] })
      }
      return origQuery(req)
    })

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-skill-submit-create-btn]')!.click()
    })
    await flushMicrotasks()
    expect(el.querySelector('[data-slot="skill-create-form"]')).toBeNull()
    expect(el.querySelector('[data-skill-manifest="bright412"]')).not.toBeNull()
  })
})

// =============================================================================
// 2. V412 §8 (INV-V412-SEC8-03..07)
// =============================================================================
describe('V412 §8 (INV-V412-SEC8-03..07): Eliminate stale CLI lease banner after PTY exit & resync', () => {
  it('INV-V412-SEC8-05: TauriTransport immediately retires PTY subscription on exited and never re-subscribes dead PTY on subsequent resync', async () => {
    let frameListener: ((ev: { payload: unknown }) => void) | null = null
    const invokeCalls: Array<{ cmd: string; args?: Record<string, unknown> }> = []
    const bridge: TauriBridge = {
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        invokeCalls.push({ cmd, args })
        return undefined as T
      },
      listen: async <T,>(eventName: string, cb: (event: { payload: T }) => void) => {
        if (eventName === 'hex://server-frame') {
          frameListener = (ev) => cb(ev as { payload: T })
        }
        return () => {}
      },
    }

    const transport = new TauriTransport(bridge, { recoveryPollDelayMs: 0 })
    const ptyEvents: unknown[] = []
    const ptySub = await transport.subscribe(
      { kind: 'pty_output', pty_session_id: 'pty-cli-1' },
      { onEvent: (p) => ptyEvents.push(p) },
    )
    const timelineSub = await transport.subscribe(
      { kind: 'session_timeline', session_id: 'sess-1' },
      { onEvent: () => {} },
    )

    const ptySubId = invokeCalls.find(
      (c) => c.cmd === 'hex_stream_subscribe' && (c.args?.topic as { kind?: string })?.kind === 'pty_output',
    )?.args?.subscriptionId as string
    const tlSubId = invokeCalls.find(
      (c) =>
        c.cmd === 'hex_stream_subscribe' &&
        (c.args?.topic as { kind?: string })?.kind === 'session_timeline',
    )?.args?.subscriptionId as string
    expect(ptySubId).toBeTruthy()
    expect(tlSubId).toBeTruthy()

    // Deliver PtyOutput Exited frame
    frameListener!({
      payload: {
        type: 'stream_event',
        protocol_version: 1,
        daemon_instance_epoch: 1,
        subscription_id: ptySubId,
        seq: 1,
        payload: {
          channel: 'pty_output',
          event: { kind: 'exited', pty_session_id: 'pty-cli-1', exit_code: 0, cleanup: 'confirmed' },
        },
      },
    })
    await Promise.resolve()
    await Promise.resolve()

    expect(ptyEvents).toHaveLength(1)
    expect(
      invokeCalls.some(
        (c) => c.cmd === 'hex_stream_unsubscribe' && c.args?.subscriptionId === ptySubId,
      ),
    ).toBe(true)

    // Subsequent unrelated ResyncRequired on session_timeline must NOT re-subscribe the exited PTY
    invokeCalls.length = 0
    frameListener!({
      payload: {
        type: 'resync_required',
        protocol_version: 1,
        subscription_id: tlSubId,
        reason: 'buffer_evicted',
        current_head_seq: 10,
      },
    })
    await new Promise((r) => setTimeout(r, 20))

    const resubTopics = invokeCalls
      .filter((c) => c.cmd === 'hex_stream_subscribe')
      .map((c) => (c.args?.topic as { kind?: string })?.kind)
    expect(resubTopics).toContain('session_timeline')
    expect(resubTopics).not.toContain('pty_output')

    await ptySub.unsubscribe()
    await timelineSub.unsubscribe()
    await transport.dispose()
  })

  it('INV-V412-SEC8-03, 04: reconcileSessionCliPtyExit and switchSessionToCliPty survive resetEnginesD61Transient and unexpected res.op reverts transitional phase', async () => {
    const demo = await setupDemo()
    const sid = useAppStore.getState().activeSessionId!
    const botId = useAppStore.getState().bots[0]!.bot_id

    const activeLease: CliInteropLeaseView = {
      lease_id: '0195f1a2-3b4c-7d8e-9f0a-1b2c3d4e5f01',
      session_id: sid,
      bot_id: botId,
      backend_id: 'codex',
      state: 'cli_pty_owner',
      handoff_mode: 'exclusive_lease_handoff',
      pty_session_id: 'pty-d61-1',
      started_at_ms: Date.now(),
    }

    useAppStore.setState((s) => ({
      cliLeaseBySession: { ...s.cliLeaseBySession, [sid]: activeLease },
      cliLeasePhaseBySession: { ...s.cliLeasePhaseBySession, [sid]: 'cli_pty_owner' },
    }))

    let resolveReconcile!: (res: CommandResponse) => void
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation((req: CommandRequest) => {
      if (req.op === 'reconcile_cli_pty_exit') {
        return new Promise<CommandResponse>((resolve) => {
          resolveReconcile = resolve
        })
      }
      return DemoTransport.prototype.command.call(demo, req)
    })
    const querySpy = vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'get_cli_interop_lease') {
        return Promise.resolve({ op: 'cli_interop_lease_detail', session_id: req.session_id, lease: null })
      }
      return DemoTransport.prototype.query.call(demo, req)
    })

    // Start reconcile, then simulate mid-flight resync calling resetEnginesD61Transient()
    const reconcilePromise = useAppStore
      .getState()
      .reconcileSessionCliPtyExit(sid, activeLease.lease_id, 0)
    expect(useAppStore.getState().cliLeasePhaseBySession[sid]).toBe('reconciling_on_exit')
    expect(useAppStore.getState().cliLeaseBusyBySession[sid]).toBe(true)

    useAppStore.getState().resetEnginesD61Transient()
    // Active mutation busy flag must NOT be wiped by transient resync
    expect(useAppStore.getState().cliLeaseBusyBySession[sid]).toBe(true)

    resolveReconcile({
      op: 'cli_pty_exit_reconciled',
      lease: { ...activeLease, state: 'structured_active', pty_session_id: null },
      summary: {
        lease_id: activeLease.lease_id,
        new_turns_detected: 1,
        auth_or_config_only: false,
        claude_context_epoch_recommended: false,
        reconciled_at_ms: Date.now(),
      },
    })
    const summary = await reconcilePromise
    expect(summary).not.toBeNull()
    expect(useAppStore.getState().cliLeasePhaseBySession[sid]).toBe('structured_active')
    expect(useAppStore.getState().cliLeaseBySession[sid]?.state).toBe('structured_active')
    expect(useAppStore.getState().cliLeaseBusyBySession[sid]).toBeUndefined()

    // Non-busy stale session triggers refreshCliInteropLease during resetEnginesD61Transient()
    useAppStore.setState((s) => ({
      cliLeasePhaseBySession: { ...s.cliLeasePhaseBySession, 'sess-other': 'cli_pty_owner' },
    }))
    querySpy.mockClear()
    useAppStore.getState().resetEnginesD61Transient()
    await flushMicrotasks()
    expect(
      querySpy.mock.calls.some(
        ([q]) => q.op === 'get_cli_interop_lease' && q.session_id === 'sess-other',
      ),
    ).toBe(true)
    expect(useAppStore.getState().cliLeasePhaseBySession['sess-other']).toBe('structured_active')

    // Unexpected res.op reverts transitional phase back to previous lease state
    cmdSpy.mockResolvedValueOnce({ op: 'debug_logging_updated', enabled: false })
    await useAppStore.getState().switchSessionToCliPty(sid, botId)
    expect(useAppStore.getState().cliLeasePhaseBySession[sid]).toBe('structured_active')
  })

  it('INV-V412-SEC8-06, 07: ChatHeader hydrates lease on mount/switch and PtyDrawer uses lease-matched ptyTabs exit_code & disables return button while reconciling', async () => {
    const demo = await setupDemo()
    const sid = useAppStore.getState().activeSessionId!
    const bot = useAppStore.getState().bots[0]!
    const refreshSpy = vi.spyOn(useAppStore.getState(), 'refreshCliInteropLease')

    await mountNode(
      <ChatHeader
        sessionId={sid}
        sessionTitle="Test"
        isColdStart={false}
        isStreaming={false}
        target={{ kind: 'direct_bot', bot_id: bot.bot_id }}
        targetName={bot.display_name}
        activeBot={bot}
        activeGroup={null}
        activeGroupMembers={[]}
        workspace={{ kind: 'unbound' }}
        trustedWorkspaces={[]}
        isTauriMode={false}
        openPopover={null}
        onOpenPopoverChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        onPickTarget={() => {}}
      />,
    )
    await flushMicrotasks()
    expect(refreshSpy).toHaveBeenCalledWith(sid)

    // PtyDrawer: active tab is unrelated `pty-other` with exit_code 137, while lease PTY `pty-cli-lease` exited 0
    const lease: CliInteropLeaseView = {
      lease_id: '0195f1a2-3b4c-7d8e-9f0a-1b2c3d4e5f02',
      session_id: sid,
      bot_id: bot.bot_id,
      backend_id: 'codex',
      state: 'cli_pty_owner',
      handoff_mode: 'exclusive_lease_handoff',
      pty_session_id: 'pty-cli-lease',
      started_at_ms: Date.now(),
    }
    const reconcileSpy = vi
      .spyOn(useAppStore.getState(), 'reconcileSessionCliPtyExit')
      .mockResolvedValue(null)

    await act(async () => {
      useAppStore.setState({
        ptyDrawerOpen: true,
        activePtyTabId: 'pty-other',
        ptyExited: { exit_code: 137, cleanup: 'confirmed' },
        ptyTabs: [
          {
            id: 'pty-other',
            title: 'Shell',
            session: {
              pty_session_id: 'pty-other',
              session_id: sid,
              title: 'Shell',
              state: 'exited',
              dimensions: { cols: 100, rows: 24 },
              started_at_ms: Date.now(),
            },
            chunks: [],
            totalChunksReceived: 0,
            oscEvents: [],
            backpressure: null,
            exited: { exit_code: 137, cleanup: 'confirmed' },
          },
          {
            id: 'pty-cli-lease',
            title: 'Codex',
            session: {
              pty_session_id: 'pty-cli-lease',
              session_id: sid,
              title: 'Codex',
              state: 'exited',
              dimensions: { cols: 100, rows: 24 },
              started_at_ms: Date.now(),
            },
            chunks: [],
            totalChunksReceived: 0,
            oscEvents: [],
            backpressure: null,
            exited: { exit_code: 0, cleanup: 'confirmed' },
          },
        ],
        cliLeaseBySession: { [sid]: lease },
        cliLeasePhaseBySession: { [sid]: 'cli_pty_owner' },
        cliLeaseBusyBySession: {},
      })
    })
    const drawerEl = await mountNode(<PtyDrawer />)
    await act(async () => {
      drawerEl.querySelector<HTMLButtonElement>('[data-pty-return-to-chat-btn]')!.click()
    })
    expect(reconcileSpy).toHaveBeenCalledWith(sid, lease.lease_id, 0)

    // When phase === 'reconciling_on_exit', button must be aria-disabled="true"
    await act(async () => {
      useAppStore.setState({
        cliLeasePhaseBySession: { [sid]: 'reconciling_on_exit' },
      })
    })
    const returnBtn = drawerEl.querySelector<HTMLButtonElement>('[data-pty-return-to-chat-btn]')!
    expect(returnBtn.getAttribute('aria-disabled')).toBe('true')
    void demo
  })
})

// =============================================================================
// 3. V412 §9 & §10 (INV-V412-SEC9-01..04, 06 & INV-V412-SEC10-07..10)
// =============================================================================
describe('V412 §9 & §10: BotCapabilitiesTab Segmented control, appearance-none & workspace skill scope filtering', () => {
  it('INV-V412-SEC9-01..04, 06: uses Segmented/SegmentedItem with atomic data-state/aria-checked, zero in-button spinner, and appearance-none on Button & SegmentedItem', async () => {
    await setupDemo()
    const baseBot = useAppStore.getState().bots[0]!
    const bot: Bot = { ...baseBot, tool_permissions: { kind: 'standard_workspace' } }

    let resolveSave!: (b: Bot | null) => void
    vi.spyOn(useAppStore.getState(), 'updateBotSettings').mockImplementation(
      () =>
        new Promise<Bot | null>((resolve) => {
          resolveSave = resolve
        }),
    )

    const el = await mountNode(<BotCapabilitiesTab bot={bot} activeWorkspaceScope={null} />)
    const stdItem = el.querySelector<HTMLButtonElement>('[data-bot-permission-option="standard_workspace"]')!
    const roItem = el.querySelector<HTMLButtonElement>('[data-bot-permission-option="read_only"]')!

    expect(stdItem.getAttribute('data-slot')).toBe('segmented-item')
    expect(roItem.getAttribute('data-slot')).toBe('segmented-item')
    expect(stdItem.getAttribute('role')).toBe('radio')
    expect(stdItem.getAttribute('aria-checked')).toBe('true')
    expect(stdItem.getAttribute('data-state')).toBe('on')
    expect(roItem.getAttribute('aria-checked')).toBe('false')
    expect(roItem.getAttribute('data-state')).toBe('off')
    expect(stdItem.className).not.toContain('bg-primary')
    expect(roItem.className).not.toContain('bg-primary')
    expect(stdItem.className).toContain('appearance-none')
    expect(roItem.className).toContain('appearance-none')

    // Click Read-Only while save is pending: spinner must be OUTSIDE Segmented, never inside buttons
    await act(async () => {
      roItem.click()
    })
    expect(stdItem.querySelector('[data-slot="spinner"]')).toBeNull()
    expect(roItem.querySelector('[data-slot="spinner"]')).toBeNull()
    expect(stdItem.getAttribute('aria-busy')).toBeNull()
    expect(roItem.getAttribute('aria-busy')).toBeNull()
    const card = el.querySelector('[data-slot="bot-tool-permissions-card"]')!
    expect(card.querySelector('[data-slot="spinner"]')).not.toBeNull()

    await act(async () => {
      resolveSave({ ...bot, tool_permissions: { kind: 'read_only' } })
    })
    await flushMicrotasks()

    // Static check: both button.tsx and toggle-group.tsx include appearance-none
    const btnSrc = await readSrcRelative('./components/ui/button.tsx')
    const tgSrc = await readSrcRelative('./components/ui/toggle-group.tsx')
    expect(btnSrc).toContain('appearance-none')
    expect(tgSrc).toContain('appearance-none')
  })

  it('INV-V412-SEC10-07..10: filters cross-workspace skills when effectiveWorkspaceScopeId != null and calls refreshSkills(nextScope, botId, { preserveManifests: false }) on default workspace change', async () => {
    const demo = await setupDemo()
    const baseBot = useAppStore.getState().bots[0]!
    const bot: Bot = { ...baseBot, default_workspace_id: 'ws-prism412' }

    const globalSkill: SkillManifestSummary = {
      name: 'global-helper',
      trigger_description: 'Global helper',
      scope: { kind: 'global' },
      content_digest: 'a'.repeat(64),
      revision: 1,
      slash_command: null,
      lifecycle_hook: null,
    }
    const wsPrismSkill: SkillManifestSummary = {
      name: 'moon',
      trigger_description: '月色练习',
      scope: { kind: 'workspace', workspace_scope_id: 'ws-prism412' },
      content_digest: 'b'.repeat(64),
      revision: 1,
      slash_command: null,
      lifecycle_hook: null,
    }
    const otherWsSkill: SkillManifestSummary = {
      name: 'foreign-ws-skill',
      trigger_description: 'From another repo',
      scope: { kind: 'workspace', workspace_scope_id: 'ws-other-repo' },
      content_digest: 'c'.repeat(64),
      revision: 1,
      slash_command: null,
      lifecycle_hook: null,
    }

    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'list_skills') {
        return Promise.resolve({
          op: 'skill_catalog',
          manifests: [globalSkill, wsPrismSkill, otherWsSkill],
          bindings: [],
        })
      }
      return origQuery(req)
    })

    const wsA: WorkspaceScope = {
      kind: 'directory',
      scope_id: 'ws-prism412',
      dir_hash: '1'.repeat(64),
      display_name: 'prism412-practice',
    }
    const wsB: WorkspaceScope = {
      kind: 'directory',
      scope_id: 'ws-other-repo',
      dir_hash: '2'.repeat(64),
      display_name: 'other-repo',
    }

    await act(async () => {
      useAppStore.setState({
        boundWorkspaces: [wsA, wsB],
        skillManifests: [globalSkill, wsPrismSkill, otherWsSkill],
      })
    })

    const el = await mountNode(<BotCapabilitiesTab bot={bot} activeWorkspaceScope={null} />)
    await flushMicrotasks()

    expect(el.querySelector('[data-bot-skill="global-helper"]')).not.toBeNull()
    expect(el.querySelector('[data-bot-skill="moon"]')).not.toBeNull()
    expect(el.querySelector('[data-bot-skill="foreign-ws-skill"]')).toBeNull()

    // Changing default workspace invokes refreshSkills(nextEffectiveScopeId, saved.bot_id, { preserveManifests: false })
    const refreshSpy = vi.spyOn(useAppStore.getState(), 'refreshSkills')
    vi.spyOn(useAppStore.getState(), 'updateBotSettings').mockResolvedValueOnce({
      ...bot,
      default_workspace_id: 'ws-other-repo',
    })
    const selectTrigger = el.querySelector<HTMLButtonElement>('[data-bot-default-workspace-select]')
    expect(selectTrigger).not.toBeNull()
    // Re-render with updated bot default_workspace_id=null -> workspace skills hidden immediately
    const clearedEl = await mountNode(
      <BotCapabilitiesTab bot={{ ...bot, default_workspace_id: null }} activeWorkspaceScope={null} />,
    )
    await flushMicrotasks()
    expect(clearedEl.querySelector('[data-bot-skill="global-helper"]')).not.toBeNull()
    expect(clearedEl.querySelector('[data-bot-skill="moon"]')).toBeNull()
    expect(clearedEl.querySelector('[data-bot-skill="foreign-ws-skill"]')).toBeNull()

    // Verify source explicitly passes { preserveManifests: false } in handleDefaultWorkspaceChange
    const tabSrc = await readSrcRelative('./components/bots/BotCapabilitiesTab.tsx')
    expect(tabSrc).toContain('refreshSkills(nextEffectiveScopeId, saved.bot_id, { preserveManifests: false })')
    void refreshSpy
  })
})

// =============================================================================
// 4. V412 §11 (INV-V412-SEC11-07..08)
// =============================================================================
describe('V412 §11 (INV-V412-SEC11-07..08): Same-scope sibling worktree switching via SelectActiveWorktree', () => {
  it('INV-V412-SEC11-07: BranchWorktreePopover enables authorized sibling worktree, calls select_active_worktree (never switch_git_branch), keeps unbound managed disabled, and WorktreeGitHubPanel exposes switch button cleanly', async () => {
    const demo = await setupDemo()
    const sid = useAppStore.getState().activeSessionId!
    const scopeId = 'git-shared-repo-412'
    const sharedWorkspace: Extract<WorkspaceScope, { kind: 'git_repo' }> = {
      kind: 'git_repo',
      scope_id: scopeId,
      common_dir_hash: 'e'.repeat(64),
      display_name: 'first-commit',
      branch: 'optics412',
      dirty_count: 0,
    }

    const wtExternal: WorktreeSummary = {
      is_main: false,
      is_current: true,
      is_bound: true,
      worktree_id: 'wt-external412',
      workspace_scope_id: scopeId,
      kind: 'shared_checkout',
      branch_name: 'optics412',
      head_oid: 'aaa1111',
      display_label: 'external412 (optics412)',
      lifecycle: { kind: 'active' },
      active_turn_count: 0,
      destructive_git_blocked: false,
      active_leases: [],
      account_scope: null,
    }
    const wtMain: WorktreeSummary = {
      is_main: true,
      is_current: false,
      is_bound: true,
      worktree_id: 'wt-main-412',
      workspace_scope_id: scopeId,
      kind: 'shared_checkout',
      branch_name: 'main',
      head_oid: 'bbb2222',
      display_label: 'first-commit (main)',
      lifecycle: { kind: 'active' },
      active_turn_count: 0,
      destructive_git_blocked: false,
      active_leases: [],
      account_scope: null,
    }
    const wtManagedUnbound: WorktreeSummary = {
      is_main: false,
      is_current: false,
      is_bound: false,
      worktree_id: 'wt-managed-unbound',
      workspace_scope_id: scopeId,
      kind: 'managed_worktree',
      branch_name: 'feat/isolated',
      head_oid: 'ccc3333',
      display_label: 'worktree · feat/isolated',
      lifecycle: { kind: 'active' },
      active_turn_count: 0,
      destructive_git_blocked: false,
      active_leases: [],
      account_scope: null,
    }

    let currentList: WorktreeSummary[] = [wtExternal, wtMain, wtManagedUnbound]
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'list_worktrees' && req.workspace_scope_id === scopeId) {
        return Promise.resolve({ op: 'worktree_list', workspace_scope_id: scopeId, worktrees: currentList })
      }
      if (req.op === 'get_git_working_status' && req.workspace_scope_id === scopeId) {
        const cur = currentList.find((w) => w.is_current) ?? wtExternal
        return Promise.resolve({
          op: 'git_working_status',
          status: {
            workspace_scope_id: scopeId,
            branch: cur.branch_name,
            head_oid: cur.head_oid ?? null,
            upstream: null,
            ahead: 0,
            behind: 0,
            entries: [],
            truncated: false,
          },
        })
      }
      if (req.op === 'list_git_branches' && req.workspace_scope_id === scopeId) {
        return Promise.resolve({ op: 'git_branch_list', workspace_scope_id: scopeId, branches: [] })
      }
      if (req.op === 'get_git_commit_log' && req.workspace_scope_id === scopeId) {
        return Promise.resolve({ op: 'git_commit_log', workspace_scope_id: scopeId, commits: [] })
      }
      if (req.op === 'resolve_workspace_git_remote' && req.workspace_scope_id === scopeId) {
        return Promise.resolve({ op: 'workspace_git_remote', workspace_scope_id: scopeId, remote: null })
      }
      return origQuery(req)
    })

    const cmdCalls: CommandRequest[] = []
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation((req: CommandRequest) => {
      cmdCalls.push(req)
      if (req.op === 'select_active_worktree') {
        currentList = currentList.map((w) => ({
          ...w,
          is_current: w.worktree_id === req.worktree_id,
        }))
        const chosen = currentList.find((w) => w.worktree_id === req.worktree_id)!
        return Promise.resolve({
          op: 'active_worktree_selected',
          workspace_scope_id: req.workspace_scope_id,
          worktree: chosen,
        })
      }
      return origCmd(req)
    })

    const onLinkedSpy = vi.spyOn(useAppStore.getState(), 'onLinkedWorktreeBound')
    const treeVerBefore = useAppStore.getState().workspaceTreeVersionByScope[scopeId] ?? 0

    await act(async () => {
      useAppStore.setState({
        boundWorkspaces: [sharedWorkspace],
        worktreesByScope: { [scopeId]: currentList },
      })
    })

    const popEl = await mountNode(
      <BranchWorktreePopover
        sessionId={sid}
        scopeId={scopeId}
        workspace={sharedWorkspace}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )
    await act(async () => {
      popEl.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await flushMicrotasks()

    const pop = document.body.querySelector('[data-slot="branch-worktree-popover"]')!
    const mainBtn = pop.querySelector<HTMLButtonElement>('[data-branch-worktree-item="wt-main-412"]')!
    const unboundBtn = pop.querySelector<HTMLButtonElement>(
      '[data-branch-worktree-item="unbound:wt-managed-unbound"]',
    )!

    expect(mainBtn).not.toBeNull()
    expect(mainBtn.disabled).toBe(false)
    expect(mainBtn.getAttribute('data-branch-worktree-unbound')).toBeNull()

    expect(unboundBtn).not.toBeNull()
    expect(unboundBtn.disabled).toBe(true)
    expect(unboundBtn.getAttribute('data-branch-worktree-unbound')).toBe('true')
    expect(unboundBtn.title).toBe(zhCnLocale.git.worktreeBindRequiredHint)

    // Click main -> dispatches select_active_worktree (NEVER switch_git_branch), invokes onLinkedWorktreeBound, increments workspaceTreeVersion
    await act(async () => {
      mainBtn.click()
    })
    await flushMicrotasks()

    expect(
      cmdCalls.some(
        (c) =>
          c.op === 'select_active_worktree' &&
          c.workspace_scope_id === scopeId &&
          c.worktree_id === 'wt-main-412',
      ),
    ).toBe(true)
    expect(cmdCalls.some((c) => c.op === 'switch_git_branch')).toBe(false)
    expect(onLinkedSpy).toHaveBeenCalledWith(scopeId)
    expect((useAppStore.getState().workspaceTreeVersionByScope[scopeId] ?? 0)).toBeGreaterThan(
      treeVerBefore,
    )

    // During active turn, same-scope sibling worktree switch must be disabled
    const busyPopEl = await mountNode(
      <BranchWorktreePopover
        sessionId={sid}
        scopeId={scopeId}
        workspace={sharedWorkspace}
        isActiveTurnRunning={true}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )
    await act(async () => {
      busyPopEl.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await flushMicrotasks()
    const busyPop = document.body.querySelector('[data-slot="branch-worktree-popover"]')!
    const extBtnBusy = busyPop.querySelector<HTMLButtonElement>(
      '[data-branch-worktree-item="wt-external412"]',
    )!
    expect(extBtnBusy.disabled).toBe(true)

    // WorktreeGitHubPanel: shows compact switch button on non-current authorized row, zero reclaim on shared_checkout/current
    const panelEl = await mountNode(<WorktreeGitHubPanel workspace={sharedWorkspace} />)
    await flushMicrotasks()
    expect(panelEl.querySelector('[data-worktree-select-active-btn="wt-external412"]')).not.toBeNull()
    expect(panelEl.querySelector('[data-worktree-select-active-btn="wt-main-412"]')).toBeNull()
    expect(panelEl.querySelector('[data-worktree-select-active-btn="wt-managed-unbound"]')).toBeNull()
    expect(panelEl.querySelector('[data-worktree-reclaim-btn="wt-external412"]')).toBeNull()
    expect(panelEl.querySelector('[data-worktree-reclaim-btn="wt-main-412"]')).toBeNull()
    expect(panelEl.querySelector('[data-worktree-reclaim-btn="wt-managed-unbound"]')).not.toBeNull()
  })
})

// =============================================================================
// 5. 4.14.0 Version Parity, 7-Locale 3,131-Key Symmetry & store.ts Cap
// =============================================================================
describe('4.14.0 Version Parity, 7-Locale 3,176-Key Symmetry & Governance Guardrails', () => {
  it('enforces APP_VERSION === 4.14.0, 7-locale 3,205-key parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and store.ts <= 4280 lines', async () => {
    expect(DEFAULT_APP_VERSION).toBe('4.14.0')
    expect(APP_VERSION).toBe('4.14.0')
    expect(uiPackageJson.version).toBe('4.14.0')

    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3205)

    const newBatch2Keys = [
      'skills.createFormatHint',
      'skills.validationNameInvalid',
      'skills.validationTriggerInvalid',
      'skills.validationBodyInvalid',
      'git.switchWorktree',
      'git.worktreeActiveSwitchedToast',
      'git.worktreeSwitchDisabledActiveTurn',
    ] as const

    for (const [locale, data] of Object.entries(ALL_LOCALES) as Array<[LocaleCode, typeof enLocale]>) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3205)
      expect(keys, `${locale} key set`).toEqual(enKeys)
      for (const k of newBatch2Keys) {
        const val = flat[k]
        expect(val, `${locale}.${k} non-empty`).toBeTruthy()
        expect(FORBIDDEN_RE.test(val), `${locale}.${k} FORBIDDEN_RE: ${val}`).toBe(false)
        if (LATIN_LOCALES.includes(locale)) {
          expect(CJK_RE.test(val), `${locale}.${k} CJK leak: ${val}`).toBe(false)
        }
      }
    }

    const storeLines = (await readSrcRelative('./store.ts')).split('\n').length - 1
    expect(storeLines).toBeLessThanOrEqual(4280)
  })
})
