// D78-UI-POLISH Regression Suite (3 P0 + 5 P1 + 3 P2, INV-D78-03/09/10, 7-Locale Parity, D59 & CJK Leak Guards).
import { act, createRef, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  AssemblyDraft,
  Bot,
  CommandRequest,
  QueryRequest,
  RecoveryQueueSnapshot,
  TimelineEntry,
  ToolReceiptSummary,
  WorkspaceFileEntry,
} from '@hexagon/protocol-ts'
import { Button } from '@/components/ui/button'
import { Spinner } from '@/components/ui/spinner'
import { TooltipProvider } from '@/components/ui/tooltip'
import { HiringDraftStage } from '@/components/hiring/HiringDraftStage'
import { ComposeAssembleBar } from '@/components/bots/ComposeAssembleBar'
import { BotCapabilitiesTab } from '@/components/bots/BotCapabilitiesTab'
import { BotsGroupsView } from '@/components/views/BotsGroupsView'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { isDriverUnsupported, guideSummaryCopy, readinessBadgeMeta } from '@/components/engines/enginesHelpers'
import { EnginesCatalogTab } from '@/components/engines/EnginesCatalogTab'
import { EngineGuideDialog } from '@/components/engines/EngineGuideDialog'
import { UpdateResumeBanner } from '@/components/shell/UpdateResumeBanner'
import { AppShell } from '@/components/shell/AppShell'
import { NeedsYouView } from '@/components/views/NeedsYouView'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { RightWorkbench } from '@/components/shell/RightWorkbench'
import { SpeechOutputSection } from '@/components/settings/SpeechOutputSection'
import { VoiceInputTab } from '@/components/settings/VoiceInputTab'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { ChatComposer, MAX_SEND_MESSAGE_TEXT_BYTES } from '@/components/chat/ChatComposer'
import { processIncomingAttachments, type IncomingAttachmentCandidate } from '@/lib/attachments'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException } from '@/transport/client'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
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

function makeBackend(overrides: Partial<AgentBackendStatus> = {}): AgentBackendStatus {
  return {
    backend_id: 'opencode-cli',
    host_id: { kind: 'local_host' },
    display_name: 'OpenCode CLI',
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
      installation: { kind: 'available', resolved_path: '/usr/local/bin/opencode', version: '0.4.0' },
      auth: 'unknown',
      protocol: { kind: 'incompatible', detail: 'Driver not enabled' },
      driver_version: '0.0.0',
      privilege_boundary: 'local_user_privilege',
      inspected_at_ms: 1765700000000,
    },
    ui_status: {
      primary: 'not_installed',
      sub_badges: ['protocol_incompatible'],
    },
    available_models: ['default'],
    dispatch_readiness: 'not_installed',
    ...overrides,
  }
}

function makeRecoveryQueue(sessionId: string, unresolved = true): RecoveryQueueSnapshot {
  return {
    auto_resume_safe_count: 0,
    human_review_required_count: unresolved ? 1 : 0,
    halted_count: 0,
    entries: unresolved
      ? [
          {
            command_id: 'cmd-rec-1',
            action_id: 'act-rec-1',
            session_id: sessionId,
            turn_id: 'turn-rec-1',
            status: 'review',
            attempt_count: 1,
            max_recovery_attempts: 3,
            summary: 'External write requires reconciliation',
            has_unknown_external_write: true,
            has_pending_human_approval: false,
            idempotent_safe: false,
            disposition: { kind: 'outcome_unknown_review', reasons: [] },
          },
        ]
      : [],
  }
}

describe('D78-UI-POLISH Zero-Defect Regression Suite', () => {
  beforeEach(async () => {
    vi.useRealTimers()
    localStorage.clear()
    await i18n.changeLanguage('zh-CN')
    demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })
  })

  afterEach(async () => {
    vi.useRealTimers()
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

  // -------------------------------------------------------------------------
  // D78-P0-1: Speech credential enrollment native prompt guard
  // -------------------------------------------------------------------------
  it('D78-P0-1: enrollSpeechCredential wraps native prompt cleanly on success, error, and cancellation', async () => {
    const client = useAppStore.getState().client
    let observedDuringPrompt = 0
    let mode: 'ok' | 'cancel' | 'err' = 'ok'

    const origEnroll = client.enrollSpeechCredential
    client.enrollSpeechCredential = vi.fn(async () => {
      observedDuringPrompt = useAppStore.getState().nativePromptPendingCount
      if (mode === 'cancel') {
        throw new ProtocolErrorException({
          code: 'user_cancelled',
          message: 'Cancelled',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      if (mode === 'err') {
        throw new ProtocolErrorException({
          code: 'backend_unavailable',
          message: 'Keychain storage unavailable',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return {
        provider: 'doubao_speech' as const,
        credential_receipt_id: 'rcpt-d78-1',
        fingerprint_redacted: 'ref-abcdef123456',
      }
    })

    try {
      expect(useAppStore.getState().nativePromptPendingCount).toBe(0)

      // 1. Success path
      mode = 'ok'
      const fp = await useAppStore.getState().enrollSpeechCredential('doubao_speech')
      expect(fp).toBe('ref-abcdef123456')
      expect(observedDuringPrompt).toBe(1)
      expect(useAppStore.getState().nativePromptPendingCount).toBe(0)

      // 2. Cancellation path
      mode = 'cancel'
      observedDuringPrompt = 0
      const fpCancel = await useAppStore.getState().enrollSpeechCredential('doubao_speech')
      expect(fpCancel).toBeNull()
      expect(observedDuringPrompt).toBe(1)
      expect(useAppStore.getState().nativePromptPendingCount).toBe(0)

      // 3. Error path
      mode = 'err'
      observedDuringPrompt = 0
      const fpErr = await useAppStore.getState().enrollSpeechCredential('doubao_speech')
      expect(fpErr).toBeNull()
      expect(observedDuringPrompt).toBe(1)
      expect(useAppStore.getState().nativePromptPendingCount).toBe(0)
    } finally {
      client.enrollSpeechCredential = origEnroll
    }
  })

  // -------------------------------------------------------------------------
  // D78-P0-2: Dark mode ink spinner visibility + full hiring submitting lock
  // -------------------------------------------------------------------------
  it('D78-P0-2: ink Button uses tone="ink" spinner (border-current) and HiringDraftStage locks all controls while submitting', async () => {
    const el = await mountNode(
      <div>
        <Button variant="ink" loading data-test-ink-btn>Ink</Button>
        <Button variant="primary" loading data-test-primary-btn>Primary</Button>
        <Spinner tone="ink" data-test-raw-ink-spinner />
      </div>,
    )

    const inkSpinner = el.querySelector('[data-test-ink-btn] [data-slot="spinner"]')!
    expect(inkSpinner.className).toContain('border-current/30')
    expect(inkSpinner.className).toContain('border-t-current')
    expect(inkSpinner.className).not.toContain('border-t-white')

    const primarySpinner = el.querySelector('[data-test-primary-btn] [data-slot="spinner"]')!
    expect(primarySpinner.className).toContain('border-white/30')
    expect(primarySpinner.className).toContain('border-t-white')

    const rawInkSpinner = el.querySelector('[data-test-raw-ink-spinner]')!
    expect(rawInkSpinner.className).toContain('border-current/30')

    // Full HiringDraftStage submitting lock
    const onStart = vi.fn()
    const onRoleIntentChange = vi.fn()
    const onAddProject = vi.fn()

    const stageEl = await mountNode(
      <HiringDraftStage
        hasReadyEngine
        workspaceOptions={[]}
        groups={[]}
        roleIntent="Senior Rust Security Reviewer"
        selectedWorkspaceId="__no_project__"
        selectedGroupId="__standalone__"
        submitting
        onRoleIntentChange={onRoleIntentChange}
        onWorkspaceChange={vi.fn()}
        onGroupChange={vi.fn()}
        onGoToEngines={vi.fn()}
        onAddProject={onAddProject}
        onStart={onStart}
      />,
    )

    const textarea = stageEl.querySelector<HTMLTextAreaElement>('[data-hiring-role-intent-input]')!
    expect(textarea.disabled).toBe(true)

    const chips = Array.from(stageEl.querySelectorAll<HTMLButtonElement>('[data-hiring-starter-chip]'))
    expect(chips.length).toBeGreaterThan(0)
    for (const chip of chips) expect(chip.disabled).toBe(true)

    const addProjBtn = stageEl.querySelector<HTMLButtonElement>('[data-hiring-add-project-btn]')!
    expect(addProjBtn.getAttribute('aria-disabled')).toBe('true')

    const startBtn = stageEl.querySelector<HTMLButtonElement>('[data-hiring-start-btn]')!
    expect(startBtn.getAttribute('aria-busy')).toBe('true')
    expect(startBtn.getAttribute('aria-disabled')).toBe('true')
    expect(startBtn.textContent).toContain(i18n.t('hiring.findingCandidateBtn'))
    expect(startBtn.querySelector('[data-slot="spinner"]')?.className).toContain('border-t-current')

    const banner = stageEl.querySelector('[data-slot="hiring-submitting-banner"]')!
    expect(banner).not.toBeNull()
    expect(banner.getAttribute('role')).toBe('status')
    expect(banner.getAttribute('aria-live')).toBe('polite')
    expect(banner.textContent).toContain(i18n.t('hiring.submittingBannerTitle'))

    // Attempting Enter or click does not trigger onStart
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      startBtn.click()
      chips[0].click()
    })
    expect(onStart).not.toHaveBeenCalled()
    expect(onRoleIntentChange).not.toHaveBeenCalled()
  })

  // -------------------------------------------------------------------------
  // D78-P0-3 + INV-D78-03: AI Compose human confirm default permissions + Bot editable/visible permissions
  // -------------------------------------------------------------------------
  it('D78-P0-3 (INV-D78-03): ComposeAssembleBar defaults draft confirm to standard_workspace, allows read_only override, resets per draft_id, and Bots UI edits/badges permissions', async () => {
    const client = useAppStore.getState().client
    const commandSpy = vi.spyOn(client, 'command')

    const draft1: AssemblyDraft = {
      draft_id: 'draft-d78-1',
      kind: 'group',
      complete: true,
      rationale: 'Two-member squad',
      ready_backend_count: 1,
      group: {
        display_name: 'Squad One',
        color_token: 'c1',
        policy: { routing_mode: { kind: 'smart_route', max_active_bots: 2 }, max_bot_hops: 3 },
        member_temp_ids: ['tmp-1', 'tmp-2'],
      },
      bots: [
        {
          temp_id: 'tmp-1',
          display_name: 'Builder',
          color_token: 'c1',
          soul_markdown: '# Builder',
          recommended_slots: [],
          tool_permissions: { kind: 'read_only' },
        },
        {
          temp_id: 'tmp-2',
          display_name: 'Reviewer',
          color_token: 'c2',
          soul_markdown: '# Reviewer',
          recommended_slots: [],
          tool_permissions: { kind: 'read_only' },
        },
      ],
    }

    await act(async () => {
      useAppStore.setState({ composeDraft: draft1, composeDraftId: draft1.draft_id })
    })

    const el = await mountNode(<ComposeAssembleBar />)

    // Unedited Builder defaults to standard_workspace selected in UI
    const stdBtn = el.querySelector<HTMLButtonElement>('[data-compose-perm-option="standard_workspace"]')!
    const roBtn = el.querySelector<HTMLButtonElement>('[data-compose-perm-option="read_only"]')!
    expect(stdBtn.getAttribute('aria-pressed')).toBe('true')
    expect(roBtn.getAttribute('aria-pressed')).toBe('false')

    // Switch to Reviewer (chip 1) and explicitly set it to read_only
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-member-chip="1"]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-perm-option="read_only"]')!.click()
    })
    expect(
      el.querySelector<HTMLButtonElement>('[data-compose-perm-option="read_only"]')?.getAttribute('aria-pressed'),
    ).toBe('true')

    // Switching to a brand-new draft_id resets the per-member selection map cleanly
    const draft2: AssemblyDraft = {
      ...draft1,
      draft_id: 'draft-d78-2',
      bots: draft1.bots.map((b) => ({ ...b, tool_permissions: { kind: 'read_only' } })),
    }
    await act(async () => {
      useAppStore.setState({ composeDraft: draft2, composeDraftId: draft2.draft_id })
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-member-chip="1"]')!.click()
    })
    expect(
      el
        .querySelector<HTMLButtonElement>('[data-compose-perm-option="standard_workspace"]')
        ?.getAttribute('aria-pressed'),
    ).toBe('true')

    // Switch Reviewer back to read_only on draft2, leave Builder unedited (default standard_workspace), and confirm
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-perm-option="read_only"]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-compose-confirm]')!.click()
    })

    const confirmCall = commandSpy.mock.calls.find(
      ([req]) => (req as CommandRequest).op === 'confirm_compose_draft',
    )
    expect(confirmCall).toBeDefined()
    const edited = (confirmCall![0] as Extract<CommandRequest, { op: 'confirm_compose_draft' }>).request
      .edited_draft
    expect(edited.bots[0].tool_permissions).toEqual({ kind: 'standard_workspace' })
    expect(edited.bots[1].tool_permissions).toEqual({ kind: 'read_only' })

    // BotCapabilitiesTab & BotsGroupsView read-only badge + updateBotSettings tool_permissions passthrough
    const existingBot = useAppStore.getState().bots[0]
    const roBot: Bot = {
      ...existingBot,
      bot_id: 'bot-ro-d78',
      display_name: 'Planner RO',
      tool_permissions: { kind: 'read_only' },
    }
    const stdBot: Bot = {
      ...existingBot,
      bot_id: 'bot-std-d78',
      display_name: 'Coder STD',
      tool_permissions: { kind: 'standard_workspace' },
    }
    await act(async () => {
      useAppStore.setState({
        bots: [roBot, stdBot],
        selectedBotId: roBot.bot_id,
        selectedGroupId: null,
      })
    })

    const viewEl = await mountNode(<BotsGroupsView />)
    expect(viewEl.querySelector('[data-bot-readonly-badge="bot-ro-d78"]')).not.toBeNull()
    expect(viewEl.querySelector('[data-bot-readonly-badge="bot-std-d78"]')).toBeNull()

    const capEl = await mountNode(<BotCapabilitiesTab bot={roBot} activeWorkspaceScope={null} />)
    expect(capEl.querySelector('[data-bot-current-permission]')?.getAttribute('data-bot-current-permission')).toBe(
      'read_only',
    )
    commandSpy.mockClear()
    await act(async () => {
      capEl.querySelector<HTMLButtonElement>('[data-bot-permission-option="standard_workspace"]')!.click()
    })
    const upsertCall = commandSpy.mock.calls.find(([req]) => (req as CommandRequest).op === 'upsert_bot')
    expect(upsertCall).toBeDefined()
    expect((upsertCall![0] as Extract<CommandRequest, { op: 'upsert_bot' }>).tool_permissions).toEqual({
      kind: 'standard_workspace',
    })
  })

  // -------------------------------------------------------------------------
  // D78-P1-1 + INV-D78-09: Real-disk IDE refresh on digest change + 600ms fallback
  // -------------------------------------------------------------------------
  it('D78-P1-1 (INV-D78-09): store bumps workspaceTreeVersion on settled digest with in-place receipt update, and IdeEditorPane refreshes root + subdirs + single-shot 600ms fallback', async () => {
    vi.useFakeTimers()
    const sid = useAppStore.getState().activeSessionId!
    const scopeId = 'ws-d78-ide'
    const baseSnap = useAppStore.getState().snapshots[sid]
    const ws = { kind: 'directory' as const, scope_id: scopeId, dir_hash: 'a'.repeat(64), display_name: 'd78-proj' }

    const queryCalls: Array<string | null> = []
    const client = useAppStore.getState().client
    const origQuery = client.query.bind(client)
    vi.spyOn(client, 'query').mockImplementation(async (req: QueryRequest) => {
      if (req.op === 'list_workspace_files') {
        queryCalls.push(req.rel_dir ?? null)
        const entries: WorkspaceFileEntry[] =
          req.rel_dir == null
            ? [{ rel_path: 'src', name: 'src', is_dir: true, size_bytes: 0 }]
            : [{ rel_path: 'src/app.ts', name: 'app.ts', is_dir: false, size_bytes: 120 }]
        return { op: 'workspace_files', scope_id: scopeId, entries }
      }
      return origQuery(req)
    })

    await act(async () => {
      useAppStore.setState({
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: {
            ...baseSnap,
            summary: { ...baseSnap.summary, workspace: ws },
          },
        },
        liveTurns: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-d78-1',
            attempt_epoch: 1,
            last_seq: 1,
            bot_id: useAppStore.getState().bots[0].bot_id,
            backend_id: 'claude-code',
            model_id: 'claude-sonnet-4-5',
            text: '',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            status: 'streaming',
            error: null,
          },
        },
      })
    })

    const el = await mountNode(<IdeEditorPane />)
    // Expand `src` directory
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-tree-item="src"]')!.click()
    })
    queryCalls.length = 0

    const receipt1: ToolReceiptSummary = {
      call_id: 'call-write-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'committed',
      summary: 'native_write approved',
      digest: null,
      affected_target: 'src/app.ts',
    }
    const receipt2: ToolReceiptSummary = {
      ...receipt1,
      digest: 'settled',
    }

    const activeBotId = useAppStore.getState().bots[0].bot_id

    // First tool_event (committed, digest: null) bumps tree version to 1
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'tool_event',
        session_id: sid,
        turn_id: 'turn-d78-1',
        bot_id: activeBotId,
        attempt_epoch: 1,
        seq: 2,
        receipt: receipt1,
      })
    })
    expect(useAppStore.getState().workspaceTreeVersionByScope[scopeId]).toBe(1)
    expect(useAppStore.getState().liveTurns[sid]?.tool_receipts).toHaveLength(1)

    // Advance 150ms -> primary refresh fires for root + expanded `src`
    await act(async () => {
      vi.advanceTimersByTime(160)
    })
    expect(queryCalls).toEqual([null, 'src'])

    // Advance 600ms -> single-shot fallback refresh fires once for root + `src`
    queryCalls.length = 0
    await act(async () => {
      vi.advanceTimersByTime(620)
    })
    expect(queryCalls).toEqual([null, 'src'])

    // Second tool_event with SAME call_id and digest: 'settled' updates in-place (len == 1) and bumps version to 2
    queryCalls.length = 0
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'tool_event',
        session_id: sid,
        turn_id: 'turn-d78-1',
        bot_id: activeBotId,
        attempt_epoch: 1,
        seq: 3,
        receipt: receipt2,
      })
    })
    expect(useAppStore.getState().workspaceTreeVersionByScope[scopeId]).toBe(2)
    expect(useAppStore.getState().liveTurns[sid]?.tool_receipts).toHaveLength(1)
    expect(useAppStore.getState().liveTurns[sid]?.tool_receipts[0].digest).toBe('settled')

    await act(async () => {
      vi.advanceTimersByTime(160)
    })
    expect(queryCalls).toEqual([null, 'src'])

    // Unmount before 600ms fallback -> cancelled cleanly, 0 further calls or act() warnings
    queryCalls.length = 0
    await act(async () => {
      root?.unmount()
      root = null
    })
    await act(async () => {
      vi.advanceTimersByTime(1_000)
    })
    expect(queryCalls).toEqual([])
  })

  // -------------------------------------------------------------------------
  // D78-P1-3: Honest opencode driver-unsupported UI
  // -------------------------------------------------------------------------
  it('D78-P1-3: identifies driver-unsupported engines honestly without Install CTA or auto install-plan RPC', async () => {
    const liveOpencode = makeBackend()
    const readyMismatch = makeBackend({
      backend_id: 'custom-unsupported',
      orthogonal: {
        installation: { kind: 'available', resolved_path: '/usr/local/bin/foo' },
        auth: 'authenticated',
        protocol: { kind: 'cli' },
        driver_version: '0.0.0',
        privilege_boundary: 'local_user_privilege',
        inspected_at_ms: 1765700000000,
      },
      ui_status: { primary: 'ready', sub_badges: [] },
      dispatch_readiness: 'not_installed',
    })
    const genuineMissing = makeBackend({
      backend_id: 'missing-cli',
      display_name: 'Missing CLI',
      orthogonal: {
        installation: { kind: 'missing' },
        auth: 'unknown',
        protocol: { kind: 'unknown' },
        driver_version: '0.0.0',
        privilege_boundary: 'local_user_privilege',
        inspected_at_ms: 1765700000000,
      },
      ui_status: { primary: 'not_installed', sub_badges: [] },
      dispatch_readiness: 'not_installed',
    })

    expect(isDriverUnsupported(liveOpencode)).toBe(true)
    expect(isDriverUnsupported(readyMismatch)).toBe(true)
    expect(isDriverUnsupported(genuineMissing)).toBe(false)

    const meta = readinessBadgeMeta(liveOpencode, (k) => i18n.t(k))
    expect(meta.label).toBe(i18n.t('engines.stateDriverUnsupported'))
    expect(meta.dot).toBe('off')
    expect(guideSummaryCopy(liveOpencode, (k) => i18n.t(k))).toBe(i18n.t('engines.guideDescDriverUnsupported'))

    const catEl = await mountNode(
      <EnginesCatalogTab filteredBackends={[liveOpencode, genuineMissing]} onOpenGuide={vi.fn()} />,
    )
    const opencodeBtn = catEl.querySelector<HTMLButtonElement>('[data-open-guide-btn="opencode-cli"]')!
    expect(opencodeBtn.getAttribute('data-driver-unsupported')).toBe('true')
    expect(opencodeBtn.getAttribute('data-variant')).toBe('default')
    expect(opencodeBtn.textContent).toBe(i18n.t('engines.actionViewDetails'))

    const missingBtn = catEl.querySelector<HTMLButtonElement>('[data-open-guide-btn="missing-cli"]')!
    expect(missingBtn.getAttribute('data-driver-unsupported')).toBeNull()
    expect(missingBtn.getAttribute('data-variant')).toBe('primary')
    expect(missingBtn.textContent).toBe(i18n.t('engines.actionInstall'))

    // EngineGuideDialog for driver-unsupported engine: 0 auto install plan RPC, 0 install button
    const guideSpy = vi.spyOn(useAppStore.getState(), 'guideBackend')
    await mountNode(<EngineGuideDialog target={liveOpencode} onClose={vi.fn()} />)
    const dialog = document.querySelector('[data-slot="engine-guide-dialog"]')!
    expect(dialog.querySelector('[data-guide-primary-flow="driver_unsupported"]')).not.toBeNull()
    expect(dialog.querySelector('[data-guide-request-install]')).toBeNull()
    expect(guideSpy).not.toHaveBeenCalled()
  })

  // -------------------------------------------------------------------------
  // D78-P1-4: Deduplicate top recovery banners, live count, workspace attribution, resolved red cards
  // -------------------------------------------------------------------------
  it('D78-P1-4: deduplicates recovery banners, updates UpdateResumeBanner live, localizes/attributes workspace, and neutralizes resolved historical unknown_side_effect cards', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const client = useAppStore.getState().client
    const origQuery = client.query.bind(client)

    // 1. upgradeOpsSlice creates resumeBanner ONLY when committedVersion != null (not solely from failClosedCount > 0)
    vi.spyOn(client, 'query').mockImplementation(async (req: QueryRequest) => {
      if (req.op === 'list_recovery_checkpoints') {
        return { op: 'recovery_checkpoint_list', queue: makeRecoveryQueue(sid, true) }
      }
      if (req.op === 'get_upgrade_status') {
        return {
          op: 'upgrade_status',
          status: {
            current_version: '0.3.7',
            phase: { kind: 'idle' },
            trial_timeout_ms: 30_000,
            updated_at_ms: 1765700000000,
            snapshot_precheck: null,
          },
        }
      }
      if (req.op === 'get_ui_resume_state') {
        return {
          op: 'ui_resume_state',
          state: { active_session_id: null, open_session_ids: [], split_session_id: null, updated_at_ms: 0 },
        }
      }
      return origQuery(req)
    })

    await act(async () => {
      useAppStore.setState({ resumeBanner: null })
      await useAppStore.getState().hydratePostRestartResume()
    })
    expect(useAppStore.getState().resumeBanner).toBeNull()

    // With committedVersion present, resumeBanner IS created
    await act(async () => {
      await useAppStore.getState().hydratePostRestartResume({ restoredVersion: '0.3.8' })
    })
    expect(useAppStore.getState().resumeBanner?.version).toBe('0.3.8')
    expect(useAppStore.getState().resumeBanner?.failClosedCount).toBe(1)

    // 2. UpdateResumeBanner follows live recoveryQueue and auto-hides when resolved to 0
    const bannerEl = await mountNode(<UpdateResumeBanner />)
    expect(bannerEl.querySelector('[data-slot="update-resume-banner"]')).not.toBeNull()

    await act(async () => {
      useAppStore.setState({ recoveryQueue: makeRecoveryQueue(sid, false) })
    })
    expect(bannerEl.querySelector('[data-slot="update-resume-banner"]')).toBeNull()

    // 3. AppShell hides recovery-banner on activeView === 'needs-you', localizes summary, shows workspace name
    const baseSnap = useAppStore.getState().snapshots[sid]
    await act(async () => {
      useAppStore.setState({
        activeView: 'chat',
        resumeBanner: null,
        recoveryQueue: makeRecoveryQueue(sid, true),
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: {
            ...baseSnap,
            summary: {
              ...baseSnap.summary,
              workspace: {
                kind: 'directory',
                scope_id: 'ws-attr-1',
                dir_hash: 'b'.repeat(64),
                display_name: 'alpha-repo',
              },
            },
          },
        },
      })
    })
    const shellEl = await mountNode(
      <AppShell macOverride={false}>
        <div>body</div>
      </AppShell>,
    )
    const recBanner = shellEl.querySelector('[data-slot="recovery-banner"]')!
    expect(recBanner).not.toBeNull()
    expect(recBanner.textContent).toContain(i18n.t('needsYou.externalWriteReconciliationSummary'))
    expect(recBanner.textContent).not.toContain('External write requires reconciliation')
    expect(recBanner.querySelector('[data-recovery-workspace="cmd-rec-1"]')?.textContent).toContain('alpha-repo')
    expect(recBanner.querySelector('[data-recovery-confirm="cmd-rec-1"]')?.textContent).toBe(
      i18n.t('recovery.confirmResume'),
    )

    await act(async () => {
      useAppStore.setState({ activeView: 'needs-you' })
    })
    expect(shellEl.querySelector('[data-slot="recovery-banner"]')).toBeNull()

    // 4. NeedsYouView recovery button uses calibrated copy
    vi.spyOn(useAppStore.getState(), 'refreshNeedsYou').mockResolvedValue(undefined)
    await act(async () => {
      useAppStore.setState({
        needsYouEntries: [
          {
            item_id: 'ny-rec-d78',
            rev: 1,
            severity: 'high',
            title: 'Recovery review',
            summary: 'External write requires reconciliation',
            workspace_scope_id: 'ws-attr-1',
            bot_id: null,
            requires_host_approval_receipt: true,
            created_at_ms: 1765700000000,
            detail: {
              kind: 'recovery_checkpoint',
              entry: makeRecoveryQueue(sid, true).entries[0],
            },
          },
        ],
      })
    })
    const nyEl = await mountNode(<NeedsYouView />)
    expect(nyEl.querySelector('[data-needs-you-recovery-confirm="ny-rec-d78"]')?.textContent).toBe(
      '确认已核查并解锁',
    )

    // 5. ChatMessageItem + StructuredErrorCard: historical unknown_side_effect_in_flight resolved vs active
    const noticeEntry: TimelineEntry = {
      seq: 9,
      session_id: sid,
      timestamp_ms: 1765700009000,
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'unknown_side_effect_in_flight',
        message: 'Previous write outcome unknown.',
      },
    }
    const commonProps = {
      entry: noticeEntry,
      sessionId: sid,
      isGroupChat: false,
      isGroupedContinuation: false,
      spacingClass: '',
      spacingKind: 'first' as const,
      retryPrompt: null,
      liveTurnActive: false,
      switched: false,
      bots: useAppStore.getState().bots,
      resolveBotAvatar: () => undefined,
      backendDisplayName: (id: string) => id,
      forcedExpandedCalls: {},
      highlightedCallId: null,
      resolvingToolApprovalId: null,
      onReply: vi.fn(),
    }

    // When recoveryQueue is null (not yet hydrated), keep active red card + inspect button
    await act(async () => {
      useAppStore.setState({ recoveryQueue: null, sessionErrors: {} })
    })
    const msgEl = await mountNode(<ChatMessageItem {...commonProps} />)
    expect(msgEl.querySelector('[data-error-resolved="true"]')).toBeNull()
    expect(msgEl.querySelector('[data-inspect-unknown-btn]')).not.toBeNull()

    // When recoveryQueue is hydrated with 0 unresolved checkpoints and no active error -> neutral resolved historical state
    await act(async () => {
      useAppStore.setState({ recoveryQueue: makeRecoveryQueue(sid, false), sessionErrors: {} })
    })
    const resolvedCard = msgEl.querySelector('[data-structured-error-card="true"]')!
    expect(resolvedCard.getAttribute('data-error-resolved')).toBe('true')
    expect(resolvedCard.querySelector('[data-error-resolved-badge]')?.textContent).toBe(
      i18n.t('chat.unknownSideEffectResolvedBadge'),
    )
    expect(resolvedCard.querySelector('[data-inspect-unknown-btn]')).toBeNull()
  })

  // -------------------------------------------------------------------------
  // D78-P1-5: Right Workbench terminal empty state button + workspace attribution
  // -------------------------------------------------------------------------
  it('D78-P1-5: RightWorkbench terminal empty state displays workspace name/unbound prompt and opens bottom PTY drawer', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const baseSnap = useAppStore.getState().snapshots[sid]

    await act(async () => {
      useAppStore.setState({
        ptyDrawerOpen: false,
        workbenchTabs: [{ id: 'wb-term-1', kind: 'terminal' }],
        activeWorkbenchTabId: 'wb-term-1',
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: {
            ...baseSnap,
            summary: {
              ...baseSnap.summary,
              workspace: {
                kind: 'directory',
                scope_id: 'ws-term-1',
                dir_hash: 'c'.repeat(64),
                display_name: 'my-app',
              },
            },
          },
        },
      })
    })

    const el = await mountNode(<RightWorkbench />)
    expect(el.querySelector('[data-workbench-terminal-workspace]')?.textContent).toContain('my-app')

    const openBtn = el.querySelector<HTMLButtonElement>('[data-workbench-open-terminal]')!
    expect(openBtn).not.toBeNull()
    await act(async () => {
      openBtn.click()
    })
    expect(useAppStore.getState().ptyDrawerOpen).toBe(true)

    // Unbound workspace prompts to bind a directory
    await act(async () => {
      useAppStore.setState({
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: {
            ...baseSnap,
            summary: { ...baseSnap.summary, workspace: { kind: 'unbound' } },
          },
        },
        sessions: useAppStore.getState().sessions.map((s) =>
          s.session_id === sid ? { ...s, workspace: { kind: 'unbound' } } : s,
        ),
      })
    })
    expect(el.querySelector('[data-workbench-terminal-workspace]')?.textContent).toBe(
      i18n.t('workbench.terminalUnboundHint'),
    )
  })

  // -------------------------------------------------------------------------
  // D78-P1-6: Human-readable speech credential error & direct ASR key enrollment
  // -------------------------------------------------------------------------
  it('D78-P1-6: SpeechOutputSection hides raw English error summary & exposes enroll CTA; VoiceInputTab uses speechConfig key state for doubao_asr directly on-page', async () => {
    const enrollSpy = vi.spyOn(useAppStore.getState(), 'enrollSpeechCredential').mockResolvedValue('ref-1234567890ab')
    const openSettingsSpy = vi.spyOn(useAppStore.getState(), 'openSettingsOnTab')

    await act(async () => {
      useAppStore.setState({
        speechConfig: {
          tts_engine: 'doubao_tts3',
          allow_local_tts_fallback: true,
          doubao_config: {
            asr_resource_id: 'volc.seedasr.sauc.duration',
            tts_resource_id: 'seed_tts30',
            default_speaker_id: 'multi_female_vv_v3_uranus_bigtts',
            use_sse_fallback: false,
          },
          stt_provider_key_states: [
            { provider: 'doubao_speech', key_state: { kind: 'missing' } },
          ],
        },
        speechRouteTestResult: {
          kind: 'tts',
          ok: false,
          diagnostic_code: 'missing_credential',
          latency_ms: 42,
          summary: 'Speech credential check failed: MissingCredential',
        },
      })
    })

    const outEl = await mountNode(<SpeechOutputSection />)
    const diagEl = outEl.querySelector('[data-slot="speech-route-test-result"]')!
    expect(diagEl.textContent).toContain(i18n.t('speech.diag.missing_credential'))
    expect(diagEl.textContent).not.toContain('Speech credential check failed: MissingCredential')

    const enrollNowBtn = diagEl.querySelector<HTMLButtonElement>('[data-speech-diag-enroll-btn="doubao_speech"]')!
    expect(enrollNowBtn).not.toBeNull()
    await act(async () => {
      enrollNowBtn.click()
    })
    expect(enrollSpy).toHaveBeenCalledWith('doubao_speech')

    // VoiceInputTab cloud track: doubao_asr inspects speechConfig.stt_provider_key_states (NOT services)
    enrollSpy.mockClear()
    openSettingsSpy.mockClear()
    await act(async () => {
      useAppStore.setState((s) => ({
        appSettings: {
          ...s.appSettings,
          voice: {
            enabled_track: 'cloud',
            active_engine: 'doubao_asr',
            language_hint: 'auto',
            custom_hotwords: [],
            ai_polish_enabled: true,
          },
        },
      }))
    })
    const voiceEl = await mountNode(<VoiceInputTab />)
    expect(voiceEl.querySelector('[data-voice-goto-providers="doubao_asr"]')).toBeNull()
    const directEnrollBtn = voiceEl.querySelector<HTMLButtonElement>('[data-voice-enroll-speech-key="doubao_asr"]')!
    expect(directEnrollBtn).not.toBeNull()
    await act(async () => {
      directEnrollBtn.click()
    })
    expect(enrollSpy).toHaveBeenCalledWith('doubao_speech')
    expect(openSettingsSpy).not.toHaveBeenCalled()

    // Once doubao_speech key is stored in speechConfig, doubao_asr displays ready state
    await act(async () => {
      useAppStore.setState((s) => ({
        speechConfig: {
          ...s.speechConfig!,
          stt_provider_key_states: [
            {
              provider: 'doubao_speech',
              key_state: { kind: 'stored', fingerprint_redacted: 'ref-aabbccddeeff' },
            },
          ],
        },
      }))
    })
    expect(voiceEl.querySelector('[data-voice-cloud-ready="doubao_asr"]')).not.toBeNull()
  })

  // -------------------------------------------------------------------------
  // D78-P2-1: RichToolReceiptCard clean collapsed titles
  // -------------------------------------------------------------------------
  it('D78-P2-1: RichToolReceiptCard cleans affected_target for collapsed native_write/native_command cards', async () => {
    const receipt: ToolReceiptSummary = {
      call_id: 'call-p2-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'committed',
      summary: 'native_write approved',
      affected_target: 'edit public/app.js [sha256:abc123/gen=2]',
    }
    const el = await mountNode(
      <RichToolReceiptCard receipt={receipt} turnId="t-1" sessionId="s-1" />,
    )
    expect(el.textContent).toContain('public/app.js')
    expect(el.textContent).not.toContain('native_write approved')

    const writeReceipt: ToolReceiptSummary = {
      ...receipt,
      call_id: 'call-p2-write',
      affected_target: 'write DESIGN.md [deadbeef/1]',
    }
    const elWrite = await mountNode(
      <RichToolReceiptCard receipt={writeReceipt} turnId="t-1" sessionId="s-1" />,
    )
    expect(elWrite.textContent).toContain('DESIGN.md')
    expect(elWrite.textContent).not.toContain('native_write approved')

    // Fallback cleanly when cleaned affected_target is empty
    const emptyTargetReceipt: ToolReceiptSummary = {
      ...receipt,
      call_id: 'call-p2-2',
      affected_target: '[sha256/gen]',
    }
    const el2 = await mountNode(
      <RichToolReceiptCard receipt={emptyTargetReceipt} turnId="t-1" sessionId="s-1" />,
    )
    expect(el2.textContent).toContain(
      i18n.t('toolCard.summaryToolApproved', { tool: i18n.t('toolCard.actionWriteFile') }),
    )
    expect(el2.textContent).not.toContain('approved')
    expect(el2.textContent).not.toContain('native_write')
  })

  // -------------------------------------------------------------------------
  // D78-P2-2: Unbind workspace ghost tab cleanup
  // -------------------------------------------------------------------------
  it('D78-P2-2: clearWorkspaceWorkbenchState removes workspace-only tabs and stale file titles while preserving virtual attached/ previews and browser tabs', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const scopeId = 'ws-unbind-1'

    // Case 1: No virtual preview -> ide/diff/worktree tabs removed, browser preserved, valid activeWorkbenchTabId
    await act(async () => {
      useAppStore.setState({
        ideOpenTabs: ['src/index.ts'],
        ideActivePath: 'src/index.ts',
        workbenchTabs: [
          { id: 'wb-ide-1', kind: 'ide', title: 'index.ts' },
          { id: 'wb-diff-1', kind: 'diff', title: 'Diff' },
          { id: 'wb-wt-1', kind: 'worktree', title: 'Worktree' },
          { id: 'wb-browser-1', kind: 'browser' },
        ],
        activeWorkbenchTabId: 'wb-ide-1',
      })
      useAppStore.getState().clearWorkspaceWorkbenchState(scopeId, [sid])
    })

    const st1 = useAppStore.getState()
    expect(st1.workbenchTabs.map((t) => t.kind)).toEqual(['browser'])
    expect(st1.activeWorkbenchTabId).toBe('wb-browser-1')
    expect(st1.ideOpenTabs).toEqual([])

    // Case 2: Virtual attached/ preview exists -> ide tab preserved with virtual filename title, diff/worktree removed
    await act(async () => {
      useAppStore.setState({
        ideOpenTabs: ['src/index.ts', 'attached/notes.md'],
        ideActivePath: 'src/index.ts',
        workbenchTabs: [
          { id: 'wb-ide-2', kind: 'ide', title: 'index.ts' },
          { id: 'wb-diff-2', kind: 'diff' },
        ],
        activeWorkbenchTabId: 'wb-ide-2',
      })
      useAppStore.getState().clearWorkspaceWorkbenchState(scopeId, [sid])
    })

    const st2 = useAppStore.getState()
    expect(st2.ideOpenTabs).toEqual(['attached/notes.md'])
    expect(st2.ideActivePath).toBe('attached/notes.md')
    expect(st2.workbenchTabs).toEqual([{ id: 'wb-ide-2', kind: 'ide', title: 'notes.md' }])
    expect(st2.activeWorkbenchTabId).toBe('wb-ide-2')
  })

  // -------------------------------------------------------------------------
  // D78-P1-4 (N1): UpdateResumeBanner hides fail-closed banner on needs-you without dismissing
  // -------------------------------------------------------------------------
  it('D78-P1-4 (N1): UpdateResumeBanner hides fail-closed banner on needs-you without dismissing, shows on chat while unresolved, and auto-hides when recoveryQueue clears', async () => {
    const sid = useAppStore.getState().activeSessionId!
    await act(async () => {
      useAppStore.setState({
        activeView: 'needs-you',
        recoveryQueue: makeRecoveryQueue(sid, true),
        resumeBanner: {
          version: '0.3.8',
          restoredSessionCount: 1,
          failClosedCount: 1,
          firstNeedsYouId: 'ny-rec-1',
          dismissed: false,
        },
      })
    })

    const el = await mountNode(<UpdateResumeBanner />)
    // Hidden on needs-you without dismissing
    expect(el.querySelector('[data-slot="update-resume-banner"]')).toBeNull()
    expect(useAppStore.getState().resumeBanner?.dismissed).toBe(false)

    // Navigating back to chat while checkpoints remain unresolved displays fail-closed banner
    await act(async () => {
      useAppStore.setState({ activeView: 'chat' })
    })
    const visibleBanner = el.querySelector('[data-slot="update-resume-banner"]')
    expect(visibleBanner).not.toBeNull()
    expect(visibleBanner?.getAttribute('data-resume-mode')).toBe('fail-closed')

    // Clearing recoveryQueue auto-hides the fail-closed banner
    await act(async () => {
      useAppStore.setState({ recoveryQueue: makeRecoveryQueue(sid, false) })
    })
    expect(el.querySelector('[data-slot="update-resume-banner"]')).toBeNull()
  })

  // -------------------------------------------------------------------------
  // D78-P2-3 (B1): Collapsed long-paste capsule UTF-8 byte budget & lossless convert/import guidance
  // -------------------------------------------------------------------------
  it('D78-P2-3 (B1): ComposerPasteCapsules converts accepted pastes into real richAttachments and preserves snippet verbatim on cumulative >128 KiB or promise rejection', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const oversizedText = 'A'.repeat(MAX_SEND_MESSAGE_TEXT_BYTES + 2048) // 18 KiB > 16 KiB
    const onOpenFilePicker = vi.fn()

    const realIngestCandidates = vi.fn(async (candidates: IncomingAttachmentCandidate[]) => {
      const existing = useAppStore.getState().richAttachmentsBySession[sid] ?? []
      const res = await processIncomingAttachments(candidates, existing, 'files', 'truncated')
      if (res.accepted.length > 0) {
        useAppStore.getState().addRichAttachments(sid, res.accepted)
      }
    })

    const renderComposer = (ingestFn: (candidates: IncomingAttachmentCandidate[]) => Promise<void>) =>
      mountNode(
        <ChatComposer
          sessionId={sid}
          mac
          isTauriMode={false}
          liveTurnActive={false}
          workspace={{ kind: 'unbound' }}
          observedWorkspacePaths={[]}
          activeGroup={null}
          activeGroupMembers={[]}
          activeBackend={useAppStore.getState().backends[0] ?? null}
          activeModel="default"
          backendPopoverOpen={false}
          onBackendPopoverOpenChange={vi.fn()}
          onPopoverCloseAutoFocus={vi.fn()}
          textareaRef={createRef<HTMLTextAreaElement>()}
          onOpenFilePicker={onOpenFilePicker}
          onSend={vi.fn().mockResolvedValue(undefined)}
          onBackendSelect={vi.fn()}
          onIngestCandidates={ingestFn}
        />,
      )

    // 1. Positive path: accepted via real processIncomingAttachments -> attachment added AND snippet removed
    await act(async () => {
      useAppStore.getState().clearRichAttachments(sid, false)
      useAppStore.getState().addPastedSnippet(sid, {
        id: 'paste-d78-over',
        text: oversizedText,
        lineCount: 20,
        charCount: oversizedText.length,
        isCode: false,
        createdAt: Date.now(),
      })
    })

    const el = await renderComposer(realIngestCandidates)

    const capsule = el.querySelector('[data-paste-capsule="paste-d78-over"]')!
    expect(capsule.getAttribute('data-paste-over-budget')).toBe('true')
    const budget = capsule.querySelector('[data-paste-byte-budget="paste-d78-over"]')!
    expect(budget.textContent).toContain('18 KiB / 16 KiB')

    const importBtn = capsule.querySelector<HTMLButtonElement>('[data-paste-import-file="paste-d78-over"]')!
    await act(async () => {
      importBtn.click()
    })
    expect(onOpenFilePicker).toHaveBeenCalledWith(false)

    const convertBtn = capsule.querySelector<HTMLButtonElement>('[data-paste-convert-attachment="paste-d78-over"]')!
    await act(async () => {
      convertBtn.click()
    })
    expect(realIngestCandidates).toHaveBeenCalledTimes(1)
    expect(useAppStore.getState().richAttachmentsBySession[sid] ?? []).toHaveLength(1)
    expect(useAppStore.getState().richAttachmentsBySession[sid]?.[0].content).toBe(oversizedText)
    expect(useAppStore.getState().pastedSnippetsBySession[sid] ?? []).toHaveLength(0)

    // 2. Negative path (cumulative 100 KiB + 40 KiB = 140 KiB > 128 KiB): rejected -> snippet preserved verbatim
    const existing100KiB = 'B'.repeat(100 * 1024)
    const snippet40KiB = 'C'.repeat(40 * 1024)
    await act(async () => {
      useAppStore.getState().clearRichAttachments(sid, false)
      useAppStore.getState().addRichAttachments(sid, [
        {
          id: 'att-seed-100k',
          kind: 'file',
          label: 'seed.txt',
          fileName: 'seed.txt',
          detail: '100 KB',
          content: existing100KiB,
          mimeType: 'text/plain',
          sizeBytes: 100 * 1024,
        },
      ])
      useAppStore.getState().addPastedSnippet(sid, {
        id: 'paste-d78-cumul',
        text: snippet40KiB,
        lineCount: 40,
        charCount: snippet40KiB.length,
        isCode: false,
        createdAt: Date.now(),
      })
    })

    const convertBtn2 = el.querySelector<HTMLButtonElement>('[data-paste-convert-attachment="paste-d78-cumul"]')!
    expect(convertBtn2).not.toBeNull()
    await act(async () => {
      convertBtn2.click()
    })
    expect(useAppStore.getState().richAttachmentsBySession[sid] ?? []).toHaveLength(1)
    const remainingCumul = useAppStore.getState().pastedSnippetsBySession[sid] ?? []
    expect(remainingCumul).toHaveLength(1)
    expect(remainingCumul[0].id).toBe('paste-d78-cumul')
    expect(remainingCumul[0].text).toBe(snippet40KiB)

    // 3. Negative path (promise rejection): snippet preserved verbatim with zero unhandled rejection
    const rejectingIngest = vi.fn().mockRejectedValue(new Error('ingestion failed'))
    const elReject = await renderComposer(rejectingIngest)
    const convertBtnReject = elReject.querySelector<HTMLButtonElement>(
      '[data-paste-convert-attachment="paste-d78-cumul"]',
    )!
    await act(async () => {
      convertBtnReject.click()
    })
    expect(rejectingIngest).toHaveBeenCalledTimes(1)
    const remainingAfterReject = useAppStore.getState().pastedSnippetsBySession[sid] ?? []
    expect(remainingAfterReject).toHaveLength(1)
    expect(remainingAfterReject[0].text).toBe(snippet40KiB)
  })

  // -------------------------------------------------------------------------
  // INV-D78-10 + 7-Locale Parity, 0 CJK Leaks, and 0 D59 Forbidden Words
  // -------------------------------------------------------------------------
  it('INV-D78-10: enforces 7-locale key parity, 0 CJK leaks in non-CJK locales, and 0 D59 forbidden words in all D78 keys', () => {
    const locales: Record<string, Record<string, unknown>> = {
      en: enLocale,
      es: esLocale,
      fr: frLocale,
      ja: jaLocale,
      pt: ptLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
    }
    const flatten = (obj: Record<string, unknown>, prefix = ''): Record<string, string> => {
      const out: Record<string, string> = {}
      for (const [k, v] of Object.entries(obj)) {
        const key = prefix ? `${prefix}.${k}` : k
        if (typeof v === 'string') out[key] = v
        else if (v && typeof v === 'object') Object.assign(out, flatten(v as Record<string, unknown>, key))
      }
      return out
    }

    const flattened = Object.fromEntries(
      Object.entries(locales).map(([name, data]) => [name, flatten(data)]),
    )
    const baseKeys = Object.keys(flattened.en).sort()
    for (const [name, flat] of Object.entries(flattened)) {
      expect(Object.keys(flat).sort(), `Locale ${name} key parity`).toEqual(baseKeys)
    }

    // 0 CJK leaks in non-CJK locales
    const cjkRe = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
    for (const nonCjk of ['en', 'es', 'fr', 'pt']) {
      for (const [key, val] of Object.entries(flattened[nonCjk])) {
        expect(cjkRe.test(val), `CJK leak in ${nonCjk}:${key} -> ${val}`).toBe(false)
      }
    }

    // 0 D59 forbidden words across all D78 added/updated keys in all 7 locales
    const d78Keys = [
      'bots.toolPermissionsLabel',
      'bots.toolPermissionsDesc',
      'bots.permStandardWorkspace',
      'bots.permReadOnly',
      'bots.permStandardBadge',
      'bots.permReadOnlyBadge',
      'chat.unknownSideEffectResolvedBadge',
      'chat.pasteOverBudgetNotice',
      'chat.pasteConvertToAttachment',
      'chat.pasteImportViaPlus',
      'engines.stateDriverUnsupported',
      'engines.actionViewDetails',
      'engines.guideDescDriverUnsupported',
      'engines.guideDriverUnsupportedDetail',
      'hiring.findingCandidateBtn',
      'hiring.submittingBannerTitle',
      'hiring.submittingBannerDesc',
      'recovery.confirmResume',
      'speech.enrollNowBtn',
      'voice.enrollSpeechKeyHere',
      'workbench.openTerminalBtn',
      'workbench.terminalActiveWorkspace',
      'workbench.terminalUnboundHint',
    ]
    const d59ForbiddenRe = new RegExp(
      [
        `re${'lay'}`,
        '\u4e2d\u7ee7',
        '\u4e2d\u8f6c',
        '\u4e2d\u8f49',
        '\u30ea\u30ec\u30fc',
        `re${'lais'}`,
        `re${'transm'}`,
        `pr${'oxy'}`,
        '\u4ee3\u7406',
      ].join('|'),
      'i',
    )
    for (const [name, flat] of Object.entries(flattened)) {
      for (const key of d78Keys) {
        const val = flat[key]
        expect(val, `Missing ${name}:${key}`).toBeTruthy()
        expect(d59ForbiddenRe.test(val), `D59 forbidden term in ${name}:${key} -> ${val}`).toBe(false)
      }
    }
  })
})
