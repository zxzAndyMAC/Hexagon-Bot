// Dogfood R1 Frontend Root-Cause Cure + Chat Drawer GroupTask Sync Regression Suite
// Covers INV-DF1-04 (DF1-P1-2), INV-DF1-07 (DF1-P1-6), INV-DF1-10 (DF1-P2-1),
// INV-DF1-11 (DF1-P2-2), INV-DF1-12a (DF1-P2-3), INV-DF1-12b (DF1-P2-4),
// and GroupTasksDrawer/GroupTaskDetailPane 'waiting' bucket + CloseGuard wiring.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  Bot,
  GitWorkingStatus,
  GroupTask,
  SkillBindingSummary,
  SkillManifestSummary,
  ToolReceiptSummary,
  WorkspaceScope,
} from '@hexagon/protocol-ts'
import i18n from './i18n'
import { useAppStore } from './store'
import { DemoTransport, ProtocolErrorException } from './transport'
import { firstGrapheme } from './lib/grapheme'
import { buildHonestQuotaCards } from './lib/quotaWindows'
import { TooltipProvider } from './components/ui/tooltip'
import { BotAvatarWithPresence } from './components/ui/BotAvatarWithPresence'
import { GroupAvatar } from './components/ui/GroupAvatar'
import { Avatar } from './components/ui/avatar'
import { BotCapabilitiesTab } from './components/bots/BotCapabilitiesTab'
import { BotPatrolAutomationTab } from './components/bots/BotPatrolAutomationTab'
import { RichToolReceiptCard } from './components/chat/RichToolReceiptCard'
import { BranchWorktreePopover } from './components/views/BranchWorktreePopover'
import IdeEditorPane from './components/views/IdeEditorPane'
import { QuotaHoverCardPortal } from './components/shell/SidebarFooterPopovers'
import { GroupTasksDrawer } from './components/chat/GroupTasksDrawer'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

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

async function flush(ms = 20): Promise<void> {
  await act(async () => {
    await new Promise((r) => setTimeout(r, ms))
  })
}

async function setupDemoStore(): Promise<DemoTransport> {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  activeTransport = demo
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  return demo
}

function hasLoneSurrogate(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = text.charCodeAt(i + 1)
      if (!(next >= 0xdc00 && next <= 0xdfff)) return true
      i += 1
    } else if (code >= 0xdc00 && code <= 0xdfff) {
      return true
    }
  }
  return false
}

function makeCliBackend(overrides: Partial<AgentBackendStatus> & { backend_id: string; display_name: string }): AgentBackendStatus {
  const now = Date.now()
  return {
    backend_id: overrides.backend_id,
    display_name: overrides.display_name,
    kind: overrides.kind ?? 'cli',
    host_id: { kind: 'local_host' },
    capabilities: {
      streaming: true,
      native_tools: true,
      mcp_injection: true,
      session_resume: true,
      multimodal_vision: false,
      exact_usage_tokens: false,
      quota_probe: false,
      cua_compatible: false,
      cancel_inflight: true,
    },
    available_models: [],
    orthogonal: overrides.orthogonal ?? {
      installation: { kind: 'available', resolved_path: '/usr/local/bin/cli', version: '1.2.0' },
      auth: 'authenticated',
      protocol: { kind: 'cli' },
      driver_version: '1.0.0',
      privilege_boundary: 'local_user_privilege',
      inspected_at_ms: now,
    },
    ui_status: overrides.ui_status ?? { primary: 'ready', sub_badges: [] },
    quota: overrides.quota ?? null,
    steer_capability: 'unsupported',
  }
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  await unmountNode()
  if (activeTransport) {
    await activeTransport.dispose()
    activeTransport = null
  }
  vi.restoreAllMocks()
})

describe('DF1-P1-2 (INV-DF1-04): Skills Library refresh never wipes bot skill checkmarks', () => {
  it('preserves skillBindingsByBot & BotCapabilitiesTab checkmarks when refreshSkills(null, null) returns empty bindings and re-syncs on Settings close', async () => {
    const demo = await setupDemoStore()
    const baseBot = useAppStore.getState().bots[0]!
    const bot: Bot = { ...baseBot, default_workspace_id: 'ws-demo-repo' }
    const digest = 'a1'.repeat(32)
    const manifest: SkillManifestSummary = {
      name: 'qingye-frontend',
      trigger_description: 'Frontend architecture guardrails',
      scope: { kind: 'workspace', workspace_scope_id: 'ws-demo-repo' },
      content_digest: digest,
      revision: 1,
      lifecycle_hook: null,
    }
    const botBinding: SkillBindingSummary = {
      skill_name: 'qingye-frontend',
      target: { kind: 'bot', bot_id: bot.bot_id },
      content_digest: digest,
      enabled: true,
    }

    const origQuery = demo.query.bind(demo)
    const listSkillsCalls: Array<{ ws: string | null; bot: string | null }> = []
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'list_skills') {
        listSkillsCalls.push({
          ws: req.workspace_scope_id ?? null,
          bot: req.bot_id ?? null,
        })
        return Promise.resolve({
          op: 'skill_catalog',
          manifests: [manifest],
          // Daemon returns [] when bot_id is null (global Settings -> Skills Library view)
          bindings: req.bot_id === bot.bot_id ? [botBinding] : [],
        })
      }
      return origQuery(req)
    })

    const container = await mountNode(
      <BotCapabilitiesTab bot={bot} activeWorkspaceScope={null} />,
    )
    await flush()

    const skillBtnBefore = container.querySelector<HTMLButtonElement>('[data-bot-skill="qingye-frontend"]')
    expect(skillBtnBefore).not.toBeNull()
    expect(skillBtnBefore?.getAttribute('data-skill-bound')).toBe('true')
    expect(useAppStore.getState().skillBindingsByBot[bot.bot_id]).toHaveLength(1)

    // Simulate opening Settings -> Skills Library which triggers refreshSkills(null, null) -> daemon returns bindings: []
    await act(async () => {
      useAppStore.setState({ settingsOpen: true })
      await useAppStore.getState().refreshSkills(null, null)
    })
    await flush()

    // Bot checkmarks MUST remain intact!
    expect(useAppStore.getState().skillBindingsByBot[bot.bot_id]).toHaveLength(1)
    expect(
      container.querySelector('[data-bot-skill="qingye-frontend"]')?.getAttribute('data-skill-bound'),
    ).toBe('true')

    // Closing Settings transitions settingsOpen true -> false and re-syncs bot-scoped bindings
    const callsBeforeClose = listSkillsCalls.length
    await act(async () => {
      useAppStore.setState({ settingsOpen: false })
    })
    await flush()
    expect(listSkillsCalls.length).toBeGreaterThan(callsBeforeClose)
    expect(listSkillsCalls.at(-1)?.bot).toBe(bot.bot_id)
    expect(
      container.querySelector('[data-bot-skill="qingye-frontend"]')?.getAttribute('data-skill-bound'),
    ).toBe('true')
  })
})

describe('DF1-P1-6 (INV-DF1-07): Batch write approval shows full relative paths without truncation', () => {
  it('renders up to 8 complete relative paths without CSS truncate clipping and toggles expand/collapse for >8 paths', async () => {
    const eightPaths = Array.from(
      { length: 8 },
      (_, idx) => `packages/feature-${idx + 1}/src/components/ModuleFile${idx + 1}.tsx`,
    )
    const eightReceipt: ToolReceiptSummary = {
      call_id: 'call-batch-8',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'running',
      summary: 'Write 8 files',
      affected_target: eightPaths.join(', '),
      payload: {
        kind: 'approval',
        approval_id: 'appr-batch-8',
        tool_name: 'native_write',
        target: eightPaths.join(', '),
        tier: 'l2',
        requires_host_approval_receipt: true,
        resolution: null,
      },
    }

    const container8 = await mountNode(
      <RichToolReceiptCard receipt={eightReceipt} turnId="turn-8" sessionId="sess-8" />,
    )
    const rendered8 = Array.from(
      container8.querySelectorAll('[data-approval-target-path]'),
    ).map((el) => ({ text: el.textContent, cls: el.className }))
    expect(rendered8).toHaveLength(8)
    for (let i = 0; i < 8; i += 1) {
      expect(rendered8[i].text).toBe(eightPaths[i])
      expect(rendered8[i].cls).not.toContain('truncate')
    }
    expect(container8.querySelector('[data-approval-paths-toggle]')).toBeNull()

    // 12 paths + trailing (+2 more) suffix -> shows 8 initially, expands to all 12 on toggle
    const twelvePaths = Array.from(
      { length: 12 },
      (_, idx) => `crates/hex-daemon/src/module_${idx + 1}/handler_${idx + 1}.rs`,
    )
    const twelveReceipt: ToolReceiptSummary = {
      ...eightReceipt,
      call_id: 'call-batch-12',
      payload: {
        kind: 'approval',
        approval_id: 'appr-batch-12',
        tool_name: 'native_write',
        target: `${twelvePaths.join(', ')} (+2 more)`,
        tier: 'l2',
        requires_host_approval_receipt: true,
        resolution: null,
      },
    }

    const container12 = await mountNode(
      <RichToolReceiptCard receipt={twelveReceipt} turnId="turn-12" sessionId="sess-12" />,
    )
    expect(container12.querySelectorAll('[data-approval-target-path]')).toHaveLength(8)
    expect(container12.querySelector('[data-approval-paths-more]')?.textContent).toContain('(+2 more)')

    const toggleBtn = container12.querySelector<HTMLButtonElement>('[data-approval-paths-toggle]')!
    expect(toggleBtn).not.toBeNull()
    expect(toggleBtn.getAttribute('aria-expanded')).toBe('false')
    expect(toggleBtn.textContent).toContain('+4')

    await act(async () => {
      toggleBtn.click()
    })
    expect(toggleBtn.getAttribute('aria-expanded')).toBe('true')
    const expandedPaths = Array.from(
      container12.querySelectorAll('[data-approval-target-path]'),
    ).map((el) => el.textContent)
    expect(expandedPaths).toEqual(twelvePaths)

    await act(async () => {
      toggleBtn.click()
    })
    expect(container12.querySelectorAll('[data-approval-target-path]')).toHaveLength(8)
  })
})

describe('DF1-P2-1 (INV-DF1-10): Emoji first-grapheme avatars without lone surrogates', () => {
  it('extracts complete grapheme clusters across firstGrapheme, BotAvatarWithPresence, GroupAvatar, and Avatar', async () => {
    expect(firstGrapheme('🍃 清叶前端')).toBe('🍃')
    expect(hasLoneSurrogate(firstGrapheme('🍃 清叶前端'))).toBe(false)
    expect(firstGrapheme('   ')).toBe('?')
    expect(firstGrapheme('', 'H')).toBe('H')

    const container = await mountNode(
      <div>
        <BotAvatarWithPresence id="bot-leaf" name="🍃 清叶前端" variant="message" />
        <GroupAvatar
          name="🌿 Frontend Squad"
          members={[{ id: 'bot-leaf', name: '🍃 清叶前端' }]}
          variant="detail"
        />
        <Avatar agentId="bot-leaf" name="🍃 清叶前端" size={24} />
      </div>,
    )

    const botText = container.querySelector('[data-slot="bot-avatar-presence"]')?.textContent ?? ''
    const groupText = container.querySelector('[data-slot="group-avatar"]')?.textContent ?? ''
    const avatarText = container.querySelector('[data-slot="avatar"]')?.textContent ?? ''

    expect(botText).toContain('🍃')
    expect(groupText).toContain('🍃')
    expect(avatarText).toContain('🍃')
    expect(hasLoneSurrogate(botText)).toBe(false)
    expect(hasLoneSurrogate(groupText)).toBe(false)
    expect(hasLoneSurrogate(avatarText)).toBe(false)
  })
})

describe('DF1-P2-2 (INV-DF1-11): Look-Around patrol enable default and inline error alert', () => {
  it('normalizes max_suggestions_per_run 0 -> 3 on enable and renders role=alert inline error when save or trigger fails', async () => {
    const demo = await setupDemoStore()
    const baseBot = useAppStore.getState().bots[0]!
    const botWithZeroSuggestions: Bot = {
      ...baseBot,
      look_around: {
        enabled: false,
        cadence: 'every2_hours',
        focus_prompt: '',
        quiet_hours_utc: null,
        max_suggestions_per_run: 0,
        last_run_at_ms: null,
      },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        bots: s.bots.map((b) => (b.bot_id === botWithZeroSuggestions.bot_id ? botWithZeroSuggestions : b)),
      }))
    })

    const cmdSpy = vi.spyOn(demo, 'command')
    const container = await mountNode(<BotPatrolAutomationTab bot={botWithZeroSuggestions} />)
    await flush()

    const toggle = container.querySelector<HTMLButtonElement>('[data-look-around-switch]')!
    await act(async () => {
      toggle.click()
    })
    await flush()

    expect(cmdSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        op: 'update_look_around_config',
        bot_id: botWithZeroSuggestions.bot_id,
        config: expect.objectContaining({
          enabled: true,
          max_suggestions_per_run: 3,
        }),
      }),
    )
    expect(container.querySelector('[data-look-around-error]')).toBeNull()

    // Genuine backend failure renders accessible inline role="alert"
    cmdSpy.mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'validation_failed',
        message: 'Workspace binding is required before running patrol.',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    const runBtn = container.querySelector<HTMLButtonElement>('[data-trigger-look-around-btn]')!
    await act(async () => {
      runBtn.click()
    })
    await flush()

    const alertEl = container.querySelector('[role="alert"][data-look-around-error]')
    expect(alertEl).not.toBeNull()
    expect(alertEl?.textContent).toContain('Workspace binding is required before running patrol.')
  })
})

describe('DF1-P2-3 (INV-DF1-12a): Unborn Git repo branch fallback and IdeEditorPane status sync', () => {
  it('never labels an unborn git_repo as nonGitRepo and triggers refreshGitWorkingStatus on IdeEditorPane mount', async () => {
    const demo = await setupDemoStore()
    const unbornWorkspace: WorkspaceScope = {
      kind: 'git_repo',
      scope_id: 'ws-unborn-repo',
      common_dir_hash: 'c0'.repeat(32),
      display_name: 'empty-git-repo',
      branch: null,
      dirty_count: 0,
    }
    const unbornStatus: GitWorkingStatus = {
      workspace_scope_id: 'ws-unborn-repo',
      branch: 'main',
      head_oid: null,
      entries: [],
      ahead: 0,
      behind: 0,
    }

    // Populate ONLY ideGitStatusByScope (gitSearchByScope has no gitStatus yet)
    await act(async () => {
      useAppStore.setState({
        gitSearchByScope: {},
        ideGitStatusByScope: { 'ws-unborn-repo': unbornStatus },
      })
    })

    const container = await mountNode(
      <BranchWorktreePopover
        sessionId="sess-unborn"
        scopeId="ws-unborn-repo"
        workspace={unbornWorkspace}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )
    expect(container.querySelector('[data-ide-status-non-git]')).toBeNull()
    const branchBtn = container.querySelector('[data-ide-status-branch]')
    expect(branchBtn).not.toBeNull()
    expect(branchBtn?.textContent).toContain('main (no commits)')

    // Even before either status arrives, a git_repo workspace displays HEAD, NEVER nonGitRepo
    await act(async () => {
      useAppStore.setState({ ideGitStatusByScope: {} })
    })
    expect(container.querySelector('[data-ide-status-non-git]')).toBeNull()
    expect(container.querySelector('[data-ide-status-branch]')?.textContent).toContain('HEAD')

    // IdeEditorPane mount triggers refreshGitWorkingStatus alongside loadIdeGitStatus for git_repo scopes
    const activeSessionId = useAppStore.getState().activeSessionId!
    const refreshGitSpy = vi.fn().mockResolvedValue(unbornStatus)
    const loadIdeGitSpy = vi.fn().mockResolvedValue(unbornStatus)
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'list_workspace_files') {
        return Promise.resolve({ op: 'workspace_files', scope_id: req.scope_id, entries: [] })
      }
      return origQuery(req)
    })

    await act(async () => {
      useAppStore.setState((s) => ({
        refreshGitWorkingStatus: refreshGitSpy,
        loadIdeGitStatus: loadIdeGitSpy,
        snapshots: {
          ...s.snapshots,
          [activeSessionId]: {
            ...s.snapshots[activeSessionId]!,
            summary: {
              ...s.snapshots[activeSessionId]!.summary,
              workspace: unbornWorkspace,
            },
          },
        },
      }))
    })
    await mountNode(<IdeEditorPane />)
    await flush()

    expect(loadIdeGitSpy).toHaveBeenCalledWith('ws-unborn-repo')
    expect(refreshGitSpy).toHaveBeenCalledWith('ws-unborn-repo')
  })
})

describe('DF1-P2-4 + USAGE-TPS-P1-UI: Quota popover honestly classifies CLI engines by quota capability', () => {
  it('classifies codex/agy as awaiting_observation (never unsupported), generic local CLI as unsupported_local, and signed-out claude as unknown', async () => {
    const codexCli = makeCliBackend({
      backend_id: 'codex',
      display_name: 'Codex CLI',
      quota: null,
    })
    const agyAcp = makeCliBackend({
      backend_id: 'agy',
      display_name: 'Antigravity ACP',
      kind: 'acp',
      quota: null,
    })
    const genericCli = makeCliBackend({
      backend_id: 'custom-local-cli',
      display_name: 'Custom Local CLI',
      quota: null,
    })
    const signedOutClaude = makeCliBackend({
      backend_id: 'claude_code',
      display_name: 'Claude Code',
      ui_status: { primary: 'unauthenticated', sub_badges: [] },
      orthogonal: {
        installation: { kind: 'available', resolved_path: '/usr/local/bin/claude', version: '1.0.0' },
        auth: 'signed_out',
        protocol: { kind: 'cli' },
        driver_version: '1.0.0',
        privilege_boundary: 'local_user_privilege',
        inspected_at_ms: Date.now(),
      },
    })

    const cards = buildHonestQuotaCards([codexCli, agyAcp, genericCli, signedOutClaude], [], null)
    const codexCard = cards.find((c) => c.backendId === 'codex')
    const agyCard = cards.find((c) => c.backendId === 'agy')
    const genericCard = cards.find((c) => c.backendId === 'custom-local-cli')
    const claudeCard = cards.find((c) => c.backendId === 'claude_code')

    expect(codexCard?.state).toBe('awaiting_observation')
    expect(codexCard?.quotaQuerySupported).toBe(true)
    expect(agyCard?.state).toBe('awaiting_observation')
    expect(agyCard?.quotaQuerySupported).toBe(true)
    expect(genericCard?.state).toBe('unsupported_local')
    expect(genericCard?.quotaQuerySupported).toBe(false)
    expect(claudeCard?.state).toBe('unknown')
    expect(claudeCard?.signedOut).toBe(true)

    await mountNode(
      <QuotaHoverCardPortal
        visible={true}
        pos={{ position: 'fixed', left: 12, bottom: 48, width: 280 }}
        popRef={{ current: null }}
        tokPerSec="0 tok/s"
        quotaPinned={false}
        clientMode="tauri"
        backends={[codexCli, agyAcp, genericCli, signedOutClaude]}
        vendorWindows={[]}
        globalSpendWarn={null}
        onOpenEngines={() => {}}
        onEnter={() => {}}
        onLeave={() => {}}
        onTogglePin={() => {}}
        onOpenUsage={() => {}}
        onOpenGeneralSettings={() => {}}
      />,
    )

    const codexRow = document.body.querySelector('[data-quota-hover-row="codex"]')
    const agyRow = document.body.querySelector('[data-quota-hover-row="agy"]')
    const genericRow = document.body.querySelector('[data-quota-hover-row="custom-local-cli"]')
    const claudeRow = document.body.querySelector('[data-quota-hover-row="claude_code"]')

    expect(codexRow?.getAttribute('data-quota-state')).toBe('awaiting_observation')
    expect(codexRow?.textContent).not.toContain('Quota query not exposed by this engine')
    expect(codexRow?.querySelector('[role="progressbar"]')).toBeNull()
    expect(codexRow?.querySelector('[data-quota-sign-in-link]')).toBeNull()

    expect(agyRow?.getAttribute('data-quota-state')).toBe('awaiting_observation')
    expect(agyRow?.textContent).not.toContain('Quota query not exposed by this engine')

    expect(genericRow?.getAttribute('data-quota-state')).toBe('unsupported_local')
    expect(genericRow?.textContent).toContain('Quota query not exposed by this engine')

    expect(claudeRow?.getAttribute('data-quota-state')).toBe('unknown')
    expect(claudeRow?.querySelector('[data-quota-sign-in-link]')).not.toBeNull()
  })
})

describe('P1B-UI-SYNC Chat Drawer: waiting bucket, status dropdowns, and GroupTaskCloseGuardDialog', () => {
  it('groups waiting tasks into active waiting bucket (not closed), offers waiting in dropdowns, and triggers CloseGuardDialog on blocked close', async () => {
    const demo = await setupDemoStore()
    const group = useAppStore.getState().groups[0]!
    const memberBots = useAppStore
      .getState()
      .bots.filter((b) => group.member_bot_ids.includes(b.bot_id))

    const waitingTask: GroupTask | null = await act(async () =>
      useAppStore.getState().createGroupTask({
        groupId: group.group_id,
        title: 'Await API schema sign-off',
        status: 'waiting',
      }),
    )
    expect(waitingTask).not.toBeNull()
    demo.p1b.setTaskCloseBlockers(waitingTask!.task_id, [
      { kind: 'unresolved_ask_wizards', count: 1 },
    ])

    const container = await mountNode(
      <GroupTasksDrawer
        open={true}
        group={group}
        sessionId="sess-demo-repo"
        memberBots={memberBots}
        onClose={() => {}}
      />,
    )
    await flush(30)

    // Waiting task renders in its own active [data-task-bucket="waiting"] bucket, NOT in closed
    const waitingBucket = container.querySelector('[data-task-bucket="waiting"]')
    expect(waitingBucket).not.toBeNull()
    expect(waitingBucket?.textContent).toContain('Await API schema sign-off')
    expect(container.querySelector('[data-task-bucket="closed"]')).toBeNull()

    // Inline create form status dropdown includes 'waiting' (custom StyledSelect, 0 native <select>)
    expect(container.querySelector('select')).toBeNull()
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-group-tasks-new-toggle]')!.click()
    })
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-task-create-status]')!.click()
    })
    const createWaitingOpt = Array.from(document.body.querySelectorAll('[role="option"]')).find(
      (el) => el.textContent?.trim() === 'Waiting',
    )
    expect(createWaitingOpt).not.toBeUndefined()

    // Close create form & open task detail pane
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-group-tasks-new-toggle]')!.click()
    })
    const card = container.querySelector<HTMLElement>(`[data-group-task-card="${waitingTask!.task_id}"]`)!
    await act(async () => {
      card.click()
    })
    await flush(30)

    // Detail pane status dropdown includes 'waiting' and selecting 'done' opens GroupTaskCloseGuardDialog
    const detailStatusBtn = container.querySelector<HTMLButtonElement>('[data-task-detail-status]')!
    await act(async () => {
      detailStatusBtn.click()
    })
    const detailOptions = Array.from(document.body.querySelectorAll<HTMLElement>('[role="option"]'))
    expect(detailOptions.some((el) => el.textContent?.trim() === 'Waiting')).toBe(true)
    const doneOpt = detailOptions.find((el) => el.textContent?.trim() === 'Done')!
    expect(doneOpt).not.toBeUndefined()
    await act(async () => {
      doneOpt.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
    })
    await flush(30)

    const guardDialog = document.body.querySelector('[data-slot="group-task-close-guard-dialog"]')
    expect(guardDialog).not.toBeNull()
    expect(guardDialog?.querySelector('[data-close-block-reason="unresolved_ask_wizards"]')).not.toBeNull()

    // Force-closing from the drawer's CloseGuardDialog routes via nativeCommand + paired begin/endNativePrompt
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')
    const beginSpy = vi.fn()
    const endSpy = vi.fn()
    const origBegin = useAppStore.getState().beginNativePrompt
    const origEnd = useAppStore.getState().endNativePrompt
    useAppStore.setState({
      beginNativePrompt: () => {
        beginSpy()
        origBegin()
      },
      endNativePrompt: () => {
        endSpy()
        origEnd()
      },
    })

    const reasonInput = guardDialog!.querySelector<HTMLTextAreaElement>('[data-close-guard-reason-input]')!
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
      setter?.call(reasonInput, 'Schema review completed offline by human owner')
      reasonInput.dispatchEvent(new Event('input', { bubbles: true }))
      reasonInput.dispatchEvent(new Event('change', { bubbles: true }))
    })
    const forceBtn = guardDialog!.querySelector<HTMLButtonElement>('[data-close-guard-force-submit]')!
    await act(async () => {
      forceBtn.click()
    })
    await flush(30)

    expect(nativeSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        op: 'update_group_task',
        task_id: waitingTask!.task_id,
        status: 'done',
        force_reason: 'Schema review completed offline by human owner',
      }),
    )
    expect(beginSpy).toHaveBeenCalledTimes(1)
    expect(endSpy).toHaveBeenCalledTimes(1)
    expect(document.body.querySelector('[data-slot="group-task-close-guard-dialog"]')).toBeNull()
  })
})
