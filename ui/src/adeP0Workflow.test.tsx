// ADE-CORE-P0 Wave C2 Regression Suite:
// - D1 WorktreeGitHubPanel (P0-8, INV-ADE-28, INV-ADE-02, D52 R03): authoritative remote / GHE / null remote,
//   all 9 CheckRunConclusion lamps, controlled Create PR approval receipt & draft preservation,
//   failed check logs <= 16 KiB + retry, Watch PR (<= 2 attempts) + stale head_sha invalidation.
// - D2 ProposedPlanCard (P0-6, INV-ADE-02, INV-ADE-24): live 3/8 progress + evidence_summary pills,
//   atomic dual buttons (WorkspaceAuto/AskBeforeEdit vs Stay Read-Only), L1 badge, version monotonicity & lock.
// - D3 ManagedProcessesPopover (P0-3, INV-ADE-09, INV-ADE-10): active-session isolation, validated loopback URL
//   browser preview & non-loopback rejection, incremental cursor + expired-cursor banner, safe proc_stop lock.
// - D4 BrowserDiagnosticsPanel (P0-5, INV-ADE-14, INV-ADE-15): unblinded React key & Unexpected token,
//   Runtime.exceptionThrown safe path:line -> IDE jump (traversal/absolute/scheme rejected), sanitized Network
//   /api/auth?token=[REDACTED] with 4xx/5xx highlight, INV-ADE-15 negative control (0 sendMessage/tools/approvals).
// - D5 contextMenuGuard: .monaco-editor removed and .ide-code-surface exempt.
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  BrowserDiagnosticsSnapshot,
  CheckRunConclusion,
  GitHubCheckRunSummary,
  ManagedPortSummary,
  ManagedProcessSummary,
  ProposedPlanCard as ProposedPlanCardDto,
  QueryResponse,
  WorkspaceScope,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException } from '@/transport'
import {
  buildLoopbackPreviewUrl,
  resolveSafeExceptionFramePath,
  validateLoopbackPreviewUrl,
  validateSafeWorkspaceFramePath,
} from '@/stores/adeP0Slice'
import { checkLogCacheKey } from '@/stores/worktreeGitHubSlice'
import { keepsNativeMenu } from '@/contextMenuGuard'
import { TooltipProvider } from '@/components/ui/tooltip'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'
import { ProposedPlanCard } from '@/components/chat/ProposedPlanCard'
import { ManagedProcessesPopover } from '@/components/shell/ManagedProcessesPopover'
import { BrowserDiagnosticsPanel } from '@/components/browser/BrowserDiagnosticsPanel'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function flush(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i += 1) {
    await act(async () => {
      await Promise.resolve()
      await new Promise((r) => setTimeout(r, 0))
    })
  }
}

async function mountNode(node: React.ReactNode): Promise<HTMLDivElement> {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return host
}

function setInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
  el.dispatchEvent(new Event('change', { bubbles: true }))
}

async function bootstrapDemo(): Promise<{ sessionId: string; scopeId: string; gitWorkspace: Extract<WorkspaceScope, { kind: 'git_repo' }> }> {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  const st = useAppStore.getState()
  const gitSess = st.sessions.find((s) => !s.archived && s.workspace.kind === 'git_repo')!
  await useAppStore.getState().selectSession(gitSess.session_id)
  const gitWorkspace = gitSess.workspace as Extract<WorkspaceScope, { kind: 'git_repo' }>
  return { sessionId: gitSess.session_id, scopeId: gitWorkspace.scope_id, gitWorkspace }
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (host) {
    host.remove()
    host = null
  }
  await useAppStore.getState().disposeTransport().catch(() => {})
  vi.restoreAllMocks()
})

// ---------------------------------------------------------------------------
// D1: WorktreeGitHubPanel (P0-8, INV-ADE-28, INV-ADE-02, D52 R03)
// ---------------------------------------------------------------------------
describe('D1 · WorktreeGitHubPanel (P0-8, INV-ADE-28, INV-ADE-02)', () => {
  it('resolves authoritative Git remote (including GHE host), shows calm null-remote state, and contains 0 hexagon-org', async () => {
    const { gitWorkspace, scopeId } = await bootstrapDemo()
    const origQuery = demo.query.bind(demo)

    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'resolve_workspace_git_remote') {
        return {
          op: 'workspace_git_remote',
          workspace_scope_id: req.workspace_scope_id,
          remote: { host: 'git.corp.example', owner: 'acme-eng', repo: 'platform-ui', remote_name: 'origin' },
        }
      }
      return origQuery(req)
    })

    const el = await mountNode(<WorktreeGitHubPanel workspace={gitWorkspace} />)
    await flush()

    expect(el.querySelector('[data-github-remote-slug="acme-eng/platform-ui"]')?.textContent).toBe('acme-eng/platform-ui')
    expect(el.querySelector('[data-github-remote-host="git.corp.example"]')?.textContent).toBe('git.corp.example')
    expect(el.textContent).not.toContain('hexagon-org')

    // Now simulate null remote -> calm guidance state + disabled remote actions
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'resolve_workspace_git_remote') {
        return { op: 'workspace_git_remote', workspace_scope_id: req.workspace_scope_id, remote: null }
      }
      return origQuery(req)
    })
    await act(async () => {
      await useAppStore.getState().resolveWorkspaceGitRemote(scopeId)
    })
    await flush()

    expect(el.querySelector('[data-slot="github-no-remote"]')).not.toBeNull()
    expect(el.querySelector('[data-slot="github-no-remote"]')?.textContent).toContain('No Git remote configured')
    expect(el.querySelector<HTMLButtonElement>('[data-github-create-pr-trigger]')!.getAttribute('aria-disabled')).toBe('true')
    expect(el.querySelector<HTMLButtonElement>('[data-github-refresh-btn]')!.getAttribute('aria-disabled')).toBe('true')
  })

  it('renders all 9 CheckRunConclusion variants accurately: ONLY Success is green, Failure/TimedOut/ActionRequired are red, rest non-green', async () => {
    const { gitWorkspace } = await bootstrapDemo()
    const conclusions: CheckRunConclusion[] = [
      'success',
      'failure',
      'timed_out',
      'action_required',
      'cancelled',
      'stale',
      'unknown',
      'neutral',
      'skipped',
    ]
    const allChecks: GitHubCheckRunSummary[] = [
      ...conclusions.map((c, idx) => ({
        run_id: 5000 + idx,
        pipeline_id: 'ci',
        trigger_event: 'pull_request',
        check_name: `chk-${c}`,
        attempt: 1,
        started_at_ms: 1_700_000_000_000 + idx,
        status: 'completed' as const,
        conclusion: c,
      })),
      {
        run_id: 5099,
        pipeline_id: 'ci',
        trigger_event: 'pull_request',
        check_name: 'chk-missing',
        attempt: 1,
        started_at_ms: 1_700_000_000_100,
        status: 'completed' as const,
        conclusion: null,
      },
    ]

    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'fetch_git_hub_summary') {
        const res = await origQuery(req)
        if (res.op === 'git_hub_summary') {
          return { ...res, summary: { ...res.summary, check_runs: allChecks } }
        }
        return res
      }
      return origQuery(req)
    })

    const el = await mountNode(<WorktreeGitHubPanel workspace={gitWorkspace} />)
    await flush()

    const greenBadges = [...el.querySelectorAll('[data-check-lamp="green"]')]
    expect(greenBadges).toHaveLength(1)
    expect(greenBadges[0].getAttribute('data-github-check')).toBe('chk-success')
    expect(greenBadges[0].querySelector('[data-slot="dot"]')?.getAttribute('data-tone')).toBe('on')

    for (const redName of ['chk-failure', 'chk-timed_out', 'chk-action_required']) {
      const badge = el.querySelector(`[data-github-check="${redName}"]`)!
      expect(badge.getAttribute('data-check-lamp')).toBe('red')
      expect(badge.querySelector('[data-slot="dot"]')?.getAttribute('data-tone')).toBe('err')
    }

    for (const nonGreen of ['chk-cancelled', 'chk-stale', 'chk-unknown', 'chk-neutral', 'chk-skipped', 'chk-missing']) {
      const badge = el.querySelector(`[data-github-check="${nonGreen}"]`)!
      expect(badge.getAttribute('data-check-lamp')).not.toBe('green')
      expect(badge.querySelector('[data-slot="dot"]')?.getAttribute('data-tone')).not.toBe('on')
    }
  })

  it('enforces controlled Create PR approval receipt semantics, preserves draft on error, expands failed logs with retry, watches PR <= 2 attempts, and invalidates stale head_sha', async () => {
    const { gitWorkspace, scopeId } = await bootstrapDemo()
    const origQuery = demo.query.bind(demo)
    const origNative = demo.nativeCommand.bind(demo)
    const origCmd = demo.command.bind(demo)

    let failLogsOnce = true
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'fetch_git_hub_summary') {
        const res = await origQuery(req)
        if (res.op === 'git_hub_summary') {
          return {
            ...res,
            summary: {
              ...res.summary,
              check_runs: [
                {
                  run_id: 9101,
                  pipeline_id: 'ci',
                  trigger_event: 'pull_request',
                  check_name: 'unit-tests',
                  attempt: 1,
                  started_at_ms: 1_700_000_000_000,
                  status: 'completed',
                  conclusion: 'failure',
                },
              ],
            },
          }
        }
        return res
      }
      if (req.op === 'fetch_git_hub_failed_check_logs') {
        if (failLogsOnce) {
          failLogsOnce = false
          throw new ProtocolErrorException({
            code: 'rate_limited',
            message: 'Temporary log fetch error',
            retryable: true,
            recovery_action: { kind: 'retry' },
          })
        }
        return origQuery(req)
      }
      return origQuery(req)
    })

    const nativeSpy = vi.spyOn(demo, 'nativeCommand').mockImplementation((req) => origNative(req))
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation((req) => origCmd(req))

    const el = await mountNode(<WorktreeGitHubPanel workspace={gitWorkspace} />)
    await flush()

    // 1. Open Create PR dialog -> submit WITHOUT demo approval confirmation -> fail closed & preserve draft
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-github-create-pr-trigger]')!.click()
    })
    await flush()

    const dialog = document.querySelector('[data-slot="github-create-pr-dialog"]')!
    expect(dialog).not.toBeNull()
    const titleInput = dialog.querySelector<HTMLInputElement>('[data-pr-title-input]')!
    const bodyInput = dialog.querySelector<HTMLTextAreaElement>('[data-pr-body-input]')!
    await act(async () => {
      setInputValue(titleInput, 'feat: wire C2 workflow')
      setInputValue(bodyInput, 'Preserved PR description draft')
    })

    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-pr-submit-btn]')!.click()
    })
    await flush()
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'create_git_hub_pull_request')).toBe(false)
    expect(dialog.querySelector('[data-pr-dialog-error]')?.textContent).toContain('approval')
    expect(titleInput.value).toBe('feat: wire C2 workflow')
    expect(bodyInput.value).toBe('Preserved PR description draft')

    // Now check explicit confirmation & submit -> succeeds via nativeCommand with host_approval_receipt_id: null
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-pr-demo-confirm-checkbox]')!.click()
    })
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-pr-submit-btn]')!.click()
    })
    await flush()
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'create_git_hub_pull_request' && c.host_approval_receipt_id === null)).toBe(true)

    // 2. Failed check logs: first click errors -> Retry succeeds with <= 16 KiB sanitized <pre>
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-github-check-logs-btn="9101"]')!.click()
    })
    await flush()
    expect(el.querySelector('[data-github-check-logs-retry="9101"]')).not.toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-github-check-logs-retry="9101"]')!.click()
    })
    await flush()
    expect(querySpy.mock.calls.some(([q]) => q.op === 'fetch_git_hub_failed_check_logs' && (q.max_bytes ?? 0) <= 16_384)).toBe(true)
    const logPre = el.querySelector('[data-github-check-logs-pre="9101"]')!
    expect(logPre.textContent).toContain('Authorization: [REDACTED]')

    // 3. Watch PR toggle -> calls watch_git_hub_pull_request with auto_fix_max_attempts <= 2 & displays attempts + sha
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-github-watch-toggle="142"]')!.click()
    })
    await flush()
    const watchCall = cmdSpy.mock.calls.find(([c]) => c.op === 'watch_git_hub_pull_request')
    expect(watchCall).toBeDefined()
    expect(watchCall![0].op === 'watch_git_hub_pull_request' && watchCall![0].auto_fix_max_attempts).toBe(2)
    expect(el.querySelector('[data-github-watch-attempts="142"]')?.textContent).toContain('0/2')
    expect(el.querySelector('[data-github-watch-sha="142"]')?.textContent).toBe('0ff1b21')

    // 4. Advance head_sha -> invalidates stale check logs (scoped by repo:runId) & resets stale watch head_sha + attemptsUsed
    // Seed a cross-repo log entry with the same runId 9101 AND simulate attemptsUsed=2 on watch 142
    await act(async () => {
      useAppStore.setState((s) => ({
        githubFailedCheckLogsByRunId: {
          ...s.githubFailedCheckLogsByRunId,
          [checkLogCacheKey('other-org/other-repo', 9101)]: {
            repository: 'other-org/other-repo',
            runId: 9101,
            headSha: 'aaaa1111',
            logExcerpt: 'other repo log',
            truncated: false,
            redacted: true,
            fetchedAtMs: 1_700_000_000_000,
          },
        },
        githubPrWatchByKey: {
          ...s.githubPrWatchByKey,
          ['demo-org/hexagon-app#142']: {
            ...s.githubPrWatchByKey['demo-org/hexagon-app#142'],
            attemptsUsed: 2,
          },
        },
      }))
    })
    expect(useAppStore.getState().githubFailedCheckLogsByRunId[checkLogCacheKey('demo-org/hexagon-app', 9101)]).toBeDefined()

    await act(async () => {
      useAppStore.getState().invalidateGitHubCheckState(scopeId, '99aa88bb', 'demo-org/hexagon-app')
    })
    await flush()
    expect(useAppStore.getState().githubFailedCheckLogsByRunId[checkLogCacheKey('demo-org/hexagon-app', 9101)]).toBeUndefined()
    // Cross-repo cache entry with identical runId MUST remain isolated and intact
    expect(useAppStore.getState().githubFailedCheckLogsByRunId[checkLogCacheKey('other-org/other-repo', 9101)]?.logExcerpt).toBe('other repo log')
    // Watch entry bound to stale head_sha MUST reset attemptsUsed -> 0 and re-bind headSha -> '99aa88bb'
    expect(useAppStore.getState().githubPrWatchByKey['demo-org/hexagon-app#142']).toMatchObject({
      headSha: '99aa88bb',
      attemptsUsed: 0,
    })
    expect(el.querySelector('[data-github-check-logs-pre="9101"]')).toBeNull()

    // 5. Same-branch PR rejection (UI inline guard + demoAdeP0Handlers contract) & workspace-switch dialog hygiene
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-github-create-pr-trigger]')!.click()
    })
    await flush()
    const prDialog2 = document.querySelector('[data-slot="github-create-pr-dialog"]')!
    expect(prDialog2).not.toBeNull()
    const baseInput2 = prDialog2.querySelector<HTMLInputElement>('[data-pr-base-input]')!
    const titleInput2 = prDialog2.querySelector<HTMLInputElement>('[data-pr-title-input]')!
    const activeWts = useAppStore.getState().worktreesByScope[scopeId].filter((w) => w.lifecycle.kind === 'active')
    const preferredBranch = activeWts.find((w) => w.branch_name !== 'main')?.branch_name ?? activeWts[0].branch_name
    await act(async () => {
      setInputValue(titleInput2, 'feat: same branch probe')
      setInputValue(baseInput2, preferredBranch)
    })
    await flush()
    expect(prDialog2.querySelector('[data-pr-dialog-error]')?.textContent).toContain('must be different')
    const submitBtn2 = prDialog2.querySelector<HTMLButtonElement>('[data-pr-submit-btn]')!
    expect(submitBtn2.getAttribute('aria-disabled')).toBe('true')
    const prevPrCalls = nativeSpy.mock.calls.filter(([c]) => c.op === 'create_git_hub_pull_request').length
    await act(async () => {
      submitBtn2.click()
    })
    expect(nativeSpy.mock.calls.filter(([c]) => c.op === 'create_git_hub_pull_request')).toHaveLength(prevPrCalls)

    // Demo handler itself also rejects head === base fail-closed
    const mainWt = activeWts.find((w) => w.branch_name === 'main') ?? activeWts[0]
    await expect(
      demo.nativeCommand({
        op: 'create_git_hub_pull_request',
        workspace_scope_id: scopeId,
        worktree_id: mainWt.worktree_id,
        title: 'Invalid same-branch PR',
        body: '',
        base_branch: mainWt.branch_name,
        draft: false,
        host_approval_receipt_id: null,
      }),
    ).rejects.toThrow()

    // Switching workspace scope closes PR dialog and resets draft so nothing leaks across workspaces
    const otherWorkspace: WorkspaceScope = {
      ...gitWorkspace,
      scope_id: 'scope-other-workspace',
      display_name: 'other-repo',
    }
    await act(async () => {
      root!.render(
        <TooltipProvider>
          <WorktreeGitHubPanel workspace={otherWorkspace} />
        </TooltipProvider>,
      )
    })
    await flush()
    expect(document.querySelector('[data-slot="github-create-pr-dialog"]')).toBeNull()

    // 6. Live (tauri) mode fail-closed check: Create PR requires nativeCommand receipt and NEVER falls back to command()
    const liveCmdSpy = vi.fn()
    const liveNativeSpy = vi.fn().mockRejectedValue(
      new ProtocolErrorException({
        code: 'permission_denied_by_user',
        message: 'Host confirmation declined',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    const fakeTauriClient = {
      ...demo,
      mode: 'tauri' as const,
      command: liveCmdSpy,
      nativeCommand: liveNativeSpy,
      query: demo.query.bind(demo),
      pickAndBindWorkspace: demo.pickAndBindWorkspace.bind(demo),
      subscribe: demo.subscribe.bind(demo),
      unsubscribe: demo.unsubscribe.bind(demo),
      setResyncHandler: vi.fn(),
      setHostErrorHandler: vi.fn(),
      setHostCommandAckHandler: vi.fn(),
      setWorkspaceBoundHandler: vi.fn(),
      getDaemonInstanceEpoch: () => 1,
      dispose: vi.fn().mockResolvedValue(undefined),
    }
    let deniedRes: { ok: boolean } = { ok: true }
    await act(async () => {
      useAppStore.setState({ client: fakeTauriClient })
      deniedRes = await useAppStore.getState().createGitHubPullRequest({
        workspaceScopeId: scopeId,
        worktreeId: activeWts.find((w) => w.branch_name !== 'main')?.worktree_id ?? activeWts[0].worktree_id,
        title: 'feat: live mode test',
        body: 'body',
        baseBranch: 'main',
      })
      useAppStore.setState({ client: demo })
    })
    expect(deniedRes.ok).toBe(false)
    expect(liveNativeSpy).toHaveBeenCalledTimes(1)
    expect(liveCmdSpy).not.toHaveBeenCalled()
  })
})

// ---------------------------------------------------------------------------
// D2: ProposedPlanCard (P0-6, INV-ADE-02, INV-ADE-24)
// ---------------------------------------------------------------------------
describe('D2 · ProposedPlanCard (P0-6, INV-ADE-02, INV-ADE-24)', () => {
  function makePlan(overrides: Partial<ProposedPlanCardDto> = {}): ProposedPlanCardDto {
    const steps = Array.from({ length: 8 }, (_, idx) => ({
      step_id: `step-${idx + 1}`,
      summary: `Step ${idx + 1} implementation`,
      completed: idx < 3,
      evidence_summary: idx === 0 ? 'vitest passed (exit 0) <script>alert(1)</script>' : null,
    }))
    return {
      plan_id: 'plan-c2-1',
      session_id: 'sess-demo-repo',
      turn_id: 'turn-1',
      title: 'Implement C2 Workflow',
      steps,
      status: 'pending',
      revision_note: null,
      created_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_000_500,
      workspace_scope_id: 'scope-1',
      ...overrides,
    }
  }

  it('renders live 3/8 progress, plain-text escaped evidence pills, and atomic dual approval buttons (WorkspaceAuto/AskBeforeEdit vs Stay Read-Only)', async () => {
    const { sessionId } = await bootstrapDemo()
    const plan = makePlan({ session_id: sessionId })
    // Seed session in read_only_plan with this proposed plan
    useAppStore.setState((s) => {
      const snap = s.snapshots[sessionId]
      return {
        snapshots: {
          ...s.snapshots,
          [sessionId]: {
            ...snap,
            summary: { ...snap.summary, permission_mode: 'read_only_plan' },
            proposed_plans: [plan],
          },
        },
        permissionModeBySession: { ...s.permissionModeBySession, [sessionId]: 'read_only_plan' },
      }
    })

    const cmdSpy = vi.spyOn(demo, 'command')
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    const el = await mountNode(<ProposedPlanCard plan={plan} sessionId={sessionId} />)
    await flush()

    expect(el.querySelector('[data-plan-progress-label]')?.textContent).toBe('3/8')
    const pill = el.querySelector('[data-plan-step-evidence="step-1"]')!
    expect(pill.textContent).toContain('vitest passed (exit 0) <script>alert(1)</script>')
    expect(pill.querySelector('script')).toBeNull()

    // 1. Clicking Approve & Start Executing with WorkspaceAuto WITHOUT demo confirmation fails closed
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-plan-approve-execute-btn]')!.click()
    })
    await flush()
    expect(nativeSpy.mock.calls.some(([c]) => c.op === 'review_proposed_plan')).toBe(false)
    expect(el.querySelector('[data-plan-review-error]')?.textContent).toContain('approval')

    // 2. Confirm WorkspaceAuto explicitly -> routes via nativeCommand with transition_to_mode='workspace_auto'
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-plan-demo-confirm-checkbox]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-plan-approve-execute-btn]')!.click()
    })
    await flush()

    const autoCall = nativeSpy.mock.calls.find(([c]) => c.op === 'review_proposed_plan')
    expect(autoCall).toBeDefined()
    expect(autoCall![0]).toMatchObject({
      op: 'review_proposed_plan',
      approved: true,
      transition_to_mode: 'workspace_auto',
      host_approval_receipt_id: null,
    })
    expect(useAppStore.getState().snapshots[sessionId].summary.permission_mode).toBe('workspace_auto')
    expect(el.querySelector('[data-plan-l1-badge]')).not.toBeNull()

    // 3. Also verify AskBeforeEdit (controlled_approval) on a second pending plan
    const plan2 = makePlan({ session_id: sessionId, plan_id: 'plan-c2-ask', updated_at_ms: 1_700_000_000_900 })
    useAppStore.setState((s) => ({
      snapshots: {
        ...s.snapshots,
        [sessionId]: {
          ...s.snapshots[sessionId],
          summary: { ...s.snapshots[sessionId].summary, permission_mode: 'read_only_plan' },
          proposed_plans: [...(s.snapshots[sessionId].proposed_plans ?? []), plan2],
        },
      },
    }))
    await act(async () => {
      root!.render(
        <TooltipProvider>
          <ProposedPlanCard plan={plan2} sessionId={sessionId} />
        </TooltipProvider>,
      )
    })
    await flush()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-plan-mode-option="controlled_approval"]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-plan-approve-execute-btn]')!.click()
    })
    await flush()
    const askCall = cmdSpy.mock.calls.find(([c]) => c.op === 'review_proposed_plan' && c.plan_id === 'plan-c2-ask')
    expect(askCall).toBeDefined()
    expect(askCall![0]).toMatchObject({
      op: 'review_proposed_plan',
      approved: true,
      transition_to_mode: 'controlled_approval',
    })
    expect(useAppStore.getState().snapshots[sessionId].summary.permission_mode).toBe('controlled_approval')
  })

  it('supports Stay Read-Only without write escalation, enforces version monotonicity, and blocks double-submit', async () => {
    const { sessionId } = await bootstrapDemo()
    const v2Plan = makePlan({ session_id: sessionId, plan_id: 'plan-ro', updated_at_ms: 2000 })
    const v1StalePlan = makePlan({
      session_id: sessionId,
      plan_id: 'plan-ro',
      title: 'STALE LOWER VERSION TITLE',
      updated_at_ms: 1000,
    })

    let resolveReview!: (v: boolean) => void
    const reviewSpy = vi.fn(
      () => new Promise<boolean>((resolve) => { resolveReview = resolve }),
    )

    const el = await mountNode(
      <ProposedPlanCard plan={v2Plan} sessionId={sessionId} onReviewPlan={reviewSpy} />,
    )
    await flush()

    // Re-render with stale lower updated_at_ms -> MUST be ignored deterministically
    await act(async () => {
      root!.render(
        <TooltipProvider>
          <ProposedPlanCard plan={v1StalePlan} sessionId={sessionId} onReviewPlan={reviewSpy} />
        </TooltipProvider>,
      )
    })
    expect(el.querySelector('[data-plan-title]')?.textContent).toBe('Implement C2 Workflow')
    expect(el.querySelector('[data-slot="proposed-plan-card"]')?.getAttribute('data-plan-version')).toBe('2000')

    // Same-ms step completion + evidence update (updated_at_ms === 2000, completedCount 4 >= 3) MUST be accepted
    const v2SameMsProgressed: ProposedPlanCardDto = {
      ...v2Plan,
      steps: v2Plan.steps.map((s, idx) =>
        idx === 3 ? { ...s, completed: true, evidence_summary: 'tsc passed same-ms' } : s,
      ),
    }
    await act(async () => {
      root!.render(
        <TooltipProvider>
          <ProposedPlanCard plan={v2SameMsProgressed} sessionId={sessionId} onReviewPlan={reviewSpy} />
        </TooltipProvider>,
      )
    })
    expect(el.querySelector('[data-plan-progress-label]')?.textContent).toBe('4/8')
    expect(el.querySelector('[data-plan-step-evidence="step-4"]')?.textContent).toContain('tsc passed same-ms')

    // Same-ms regression (updated_at_ms === 2000, completedCount 2 < 4) MUST be rejected
    const v2SameMsRegressed: ProposedPlanCardDto = {
      ...v2Plan,
      steps: v2Plan.steps.map((s, idx) => ({ ...s, completed: idx < 2 })),
    }
    await act(async () => {
      root!.render(
        <TooltipProvider>
          <ProposedPlanCard plan={v2SameMsRegressed} sessionId={sessionId} onReviewPlan={reviewSpy} />
        </TooltipProvider>,
      )
    })
    expect(el.querySelector('[data-plan-progress-label]')?.textContent).toBe('4/8')

    // Escape inside revision input closes rejectOpen and stops propagation to window/parent listeners
    const outerEscSpy = vi.fn()
    window.addEventListener('keydown', outerEscSpy)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-plan-request-changes-btn]')!.click()
    })
    const revInput = el.querySelector<HTMLInputElement>('[data-plan-revision-input]')!
    expect(revInput).not.toBeNull()
    await act(async () => {
      revInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    expect(el.querySelector('[data-plan-revision-input]')).toBeNull()
    expect(outerEscSpy).not.toHaveBeenCalled()
    window.removeEventListener('keydown', outerEscSpy)

    // Double-click "Approve (Stay Read-Only)" while in-flight -> exactly 1 invocation with transitionToMode=null
    const roBtn = el.querySelector<HTMLButtonElement>('[data-plan-approve-readonly-btn]')!
    await act(async () => {
      roBtn.click()
      roBtn.click()
    })
    expect(reviewSpy).toHaveBeenCalledTimes(1)
    expect(reviewSpy).toHaveBeenCalledWith(sessionId, 'plan-ro', true, null, null, undefined)

    await act(async () => {
      resolveReview(true)
    })
    await flush()
  })
})

// ---------------------------------------------------------------------------
// D3: ManagedProcessesPopover (P0-3, INV-ADE-09, INV-ADE-10)
// ---------------------------------------------------------------------------
describe('D3 · ManagedProcessesPopover (P0-3, INV-ADE-09, INV-ADE-10)', () => {
  it('enforces active-session isolation, validated loopback preview URLs, incremental log cursor + expired banner, and safe proc_stop lock', async () => {
    const { sessionId } = await bootstrapDemo()
    const otherSession = useAppStore.getState().sessions.find((s) => s.session_id !== sessionId)!

    // Validator unit checks (INV-ADE-16)
    expect(validateLoopbackPreviewUrl('http://localhost:3000/app')).toBe('http://localhost:3000/app')
    expect(validateLoopbackPreviewUrl('http://127.0.0.1:5173/')).toBe('http://127.0.0.1:5173/')
    expect(validateLoopbackPreviewUrl('http://[::1]:8080/')).toBe('http://[::1]:8080/')
    expect(validateLoopbackPreviewUrl('http://169.254.169.254:80/latest')).toBeNull()
    expect(validateLoopbackPreviewUrl('http://user:pass@localhost:3000/')).toBeNull()
    expect(validateLoopbackPreviewUrl('javascript:alert(1)')).toBeNull()
    expect(buildLoopbackPreviewUrl('0.0.0.0', 3000, 'http')).toBeNull()

    const procA: ManagedProcessSummary = {
      proc_id: 'proc-a1',
      session_id: sessionId,
      workspace_scope_id: 'scope-a',
      run_ref_id: 'runref-a1',
      command_preview: 'npm run dev -- --port 5173',
      cwd_rel: 'ui',
      status: 'ready',
      port_hint: 5173,
      listening_ports: [5173],
      exit_code: null,
      started_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_000_000,
    }
    const portsA: ManagedPortSummary[] = [
      { port: 5173, host: '127.0.0.1', protocol: 'http', session_id: sessionId, proc_id: 'proc-a1', run_ref_id: 'runref-a1', observed_at_ms: 1_700_000_000_000 },
      // Non-loopback host MUST be filtered out fail-closed
      { port: 80, host: '169.254.169.254', protocol: 'http', session_id: sessionId, proc_id: 'proc-a1', run_ref_id: 'runref-a1', observed_at_ms: 1_700_000_000_000 },
    ]

    let logCallCount = 0
    let resolveStop!: () => void
    const stopGate = new Promise<void>((r) => { resolveStop = r })
    const origQuery = demo.query.bind(demo)
    const origCmd = demo.command.bind(demo)

    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_managed_processes') {
        return {
          op: 'managed_process_list',
          session_id: req.session_id,
          processes: req.session_id === sessionId ? [procA] : [],
          max_per_session: 4,
        }
      }
      if (req.op === 'list_managed_ports') {
        return {
          op: 'managed_port_list',
          session_id: req.session_id,
          ports: req.session_id === sessionId ? portsA : [],
          scanned_at_ms: 1_700_000_000_100,
        }
      }
      if (req.op === 'read_managed_process_log') {
        logCallCount += 1
        if (logCallCount === 1) {
          return {
            op: 'managed_process_log',
            session_id: req.session_id,
            proc_id: req.proc_id,
            cursor: req.cursor,
            next_cursor: 48,
            dropped_bytes: 0,
            log_chunk: 'VITE ready at http://127.0.0.1:5173/\n',
            redacted: true,
            eof: true,
          }
        }
        return {
          op: 'managed_process_log',
          session_id: req.session_id,
          proc_id: req.proc_id,
          cursor: req.cursor,
          next_cursor: 4096,
          dropped_bytes: 2048,
          log_chunk: '[after ring wrap] HMR updated\n',
          redacted: true,
          eof: true,
        }
      }
      return origQuery(req)
    })

    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'stop_managed_process') {
        await stopGate
        return {
          op: 'managed_process_stopped',
          session_id: req.session_id,
          proc_id: req.proc_id,
          cleanup: 'confirmed',
          stopped_at_ms: 1_700_000_001_000,
        }
      }
      return origCmd(req)
    })

    const openBrowserSpy = vi.spyOn(useAppStore.getState(), 'openUrlInBrowserSidecar').mockResolvedValue()

    const el = await mountNode(<ManagedProcessesPopover sessionId={sessionId} />)
    // P3: Background silent hydration on mount populates running count badge BEFORE the user clicks the trigger
    await flush()
    expect(el.querySelector('[data-managed-procs-count]')?.textContent).toBe('1')

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-managed-procs-trigger]')!.click()
    })
    await flush()

    const pop = document.querySelector('[data-slot="managed-processes-popover"]')!
    expect(pop).not.toBeNull()
    expect(pop.querySelector('[data-managed-proc-row="proc-a1"]')).not.toBeNull()
    // Non-loopback metadata IP must NEVER render
    expect(pop.querySelector('[data-managed-port-pill="169.254.169.254:80"]')).toBeNull()
    expect(pop.querySelector('[data-managed-port-pill="127.0.0.1:5173"]')).not.toBeNull()

    // P3: Escape on PopoverContent stops propagation (isolated from parent listeners)
    const docEscSpy = vi.fn()
    const onBodyKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') docEscSpy()
    }
    document.body.addEventListener('keydown', onBodyKeyDown)
    await act(async () => {
      pop.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    await flush()
    document.body.removeEventListener('keydown', onBodyKeyDown)
    expect(document.querySelector('[data-slot="managed-processes-popover"]')).toBeNull()

    // Re-open popover for logs/preview/stop assertions
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-managed-procs-trigger]')!.click()
    })
    await flush()
    const popLogs = document.querySelector('[data-slot="managed-processes-popover"]')!

    // 1. Expand incremental logs -> monotonic cursor -> second read reports cursor expired banner (INV-ADE-10)
    await act(async () => {
      popLogs.querySelector<HTMLButtonElement>('[data-managed-proc-logs-btn="proc-a1"]')!.click()
    })
    await flush()
    expect(popLogs.querySelector('[data-managed-proc-log-pre="proc-a1"]')?.textContent).toContain('VITE ready')
    expect(popLogs.querySelector('[data-managed-proc-log-expired="proc-a1"]')).toBeNull()

    await act(async () => {
      popLogs.querySelector<HTMLButtonElement>('[data-managed-proc-log-poll="proc-a1"]')!.click()
    })
    await flush()
    expect(popLogs.querySelector('[data-managed-proc-log-expired="proc-a1"]')).not.toBeNull()
    expect(popLogs.querySelector('[data-managed-proc-log-pre="proc-a1"]')?.textContent).toContain('HMR updated')

    // 2. Click validated loopback Preview BEFORE stopping -> opens built-in browser sidecar with validated loopback URL
    await act(async () => {
      popLogs.querySelector<HTMLButtonElement>('[data-managed-proc-preview="proc-a1"]')!.click()
    })
    expect(openBrowserSpy).toHaveBeenCalledWith('http://127.0.0.1:5173/')

    // Re-open popover and click Stop twice concurrently -> per-process lock sends exactly 1 stop_managed_process bound to proc_id
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-managed-procs-trigger]')!.click()
    })
    await flush()
    const pop2 = document.querySelector('[data-slot="managed-processes-popover"]')!
    const stopBtn = pop2.querySelector<HTMLButtonElement>('[data-managed-proc-stop="proc-a1"]')!
    await act(async () => {
      stopBtn.click()
      stopBtn.click()
    })
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'stop_managed_process')).toHaveLength(1)
    expect(cmdSpy.mock.calls.find(([c]) => c.op === 'stop_managed_process')![0]).toMatchObject({
      op: 'stop_managed_process',
      session_id: sessionId,
      proc_id: 'proc-a1',
    })
    resolveStop()
    await flush()

    // 4. Active-session isolation (INV-ADE-09): switching sessions clears processes immediately AND discards late async responses
    let resolveStaleList!: (val: QueryResponse) => void
    vi.spyOn(demo, 'query').mockImplementationOnce(
      () => new Promise<QueryResponse>((resolve) => { resolveStaleList = resolve }),
    )
    let staleRefresh!: Promise<void>
    await act(async () => {
      staleRefresh = useAppStore.getState().refreshManagedProcesses(sessionId)
      await useAppStore.getState().selectSession(otherSession.session_id)
      resolveStaleList({
        op: 'managed_process_list',
        session_id: sessionId,
        processes: [procA],
        max_per_session: 4,
      })
      await staleRefresh
    })
    await flush()
    expect(useAppStore.getState().managedProcSessionId).toBe(otherSession.session_id)
    expect(useAppStore.getState().managedProcesses).toHaveLength(0)

    // P3: Clearing activeSessionId -> null outside selectSession also clears managed process state
    await act(async () => {
      useAppStore.setState({ managedProcesses: [procA], managedPorts: portsA })
      useAppStore.setState({ activeSessionId: null })
    })
    expect(useAppStore.getState().managedProcSessionId).toBeNull()
    expect(useAppStore.getState().managedProcesses).toHaveLength(0)
    expect(useAppStore.getState().managedPorts).toHaveLength(0)
  })
})

// ---------------------------------------------------------------------------
// D4: BrowserDiagnosticsPanel (P0-5, INV-ADE-14, INV-ADE-15)
// ---------------------------------------------------------------------------
describe('D4 · BrowserDiagnosticsPanel (P0-5, INV-ADE-14, INV-ADE-15)', () => {
  it('renders unblinded console/exceptions/network, validates safe IDE jump paths, and strictly obeys INV-ADE-15 on Attach Diagnostics', async () => {
    const { sessionId } = await bootstrapDemo()
    const sendSpy = vi.spyOn(demo, 'command')
    const openFileSpy = vi.fn()

    // Path validator negative controls (strict relative + P1 loopback dev-server URL resolution)
    expect(validateSafeWorkspaceFramePath('src/App.tsx')).toBe('src/App.tsx')
    expect(validateSafeWorkspaceFramePath('../etc/passwd')).toBeNull()
    expect(validateSafeWorkspaceFramePath('/etc/passwd')).toBeNull()
    expect(validateSafeWorkspaceFramePath('file:///etc/passwd')).toBeNull()
    expect(validateSafeWorkspaceFramePath('http://evil.test/a.js')).toBeNull()
    expect(validateSafeWorkspaceFramePath('C:\\Windows\\win.ini')).toBeNull()
    expect(validateSafeWorkspaceFramePath('src/\0evil.ts')).toBeNull()
    expect(resolveSafeExceptionFramePath('http://localhost:5173/src/App.tsx?t=[REDACTED]')).toBe('src/App.tsx')
    expect(resolveSafeExceptionFramePath('http://evil.test/src/App.tsx')).toBeNull()
    expect(resolveSafeExceptionFramePath('http://localhost:5173/%2e%2e/etc/passwd')).toBeNull()
    expect(resolveSafeExceptionFramePath('http://localhost:5173/@fs/etc/passwd')).toBeNull()

    const diagnostics: BrowserDiagnosticsSnapshot = {
      session_id: sessionId,
      console_capacity: 128,
      network_capacity: 128,
      console: [
        {
          trust: 'untrusted_web_content',
          level: 'warn',
          text: 'Warning: Each child in a list should have a unique "key" prop.',
          source: 'console_api',
          category: null,
          timestamp_ms: 1000,
        },
        {
          trust: 'untrusted_web_content',
          level: 'error',
          text: 'SyntaxError: Unexpected token < in JSON at position 0',
          source: 'console_api',
          category: null,
          timestamp_ms: 1001,
        },
        {
          trust: 'untrusted_web_content',
          level: 'error',
          text: 'TypeError: Cannot read properties of null\n    at renderApp at http://localhost:5173/src/App.tsx?t=[REDACTED]:42:12',
          source: 'browser_log',
          category: 'exception',
          timestamp_ms: 1002,
        },
        {
          trust: 'untrusted_web_content',
          level: 'error',
          text: 'Error: Traversal probe at ../etc/passwd:10:1',
          source: 'browser_log',
          category: 'exception',
          timestamp_ms: 1003,
        },
        {
          trust: 'untrusted_web_content',
          level: 'error',
          text: 'Error: Absolute path probe at /etc/passwd:3:1',
          source: 'browser_log',
          category: 'exception',
          timestamp_ms: 1004,
        },
        {
          trust: 'untrusted_web_content',
          level: 'error',
          text: 'Error: Remote origin probe at http://evil.test/src/App.tsx:10:1',
          source: 'browser_log',
          category: 'exception',
          timestamp_ms: 1005,
        },
        {
          trust: 'untrusted_web_content',
          level: 'error',
          text: 'Error: Encoded traversal probe at http://localhost:5173/%2e%2e/etc/passwd:1:1',
          source: 'browser_log',
          category: 'exception',
          timestamp_ms: 1006,
        },
        {
          trust: 'untrusted_web_content',
          level: 'error',
          text: 'Error: Vite @fs probe at http://localhost:5173/@fs/etc/passwd:1:1',
          source: 'browser_log',
          category: 'exception',
          timestamp_ms: 1007,
        },
      ],
      network: [
        {
          trust: 'untrusted_web_content',
          request_id: 'r10',
          method: 'GET',
          origin: 'http://localhost:3000/api/auth?token=[REDACTED]',
          status: 401,
          mime: 'application/json',
          elapsed_ms: 88,
          failed_error: null,
        },
        {
          trust: 'untrusted_web_content',
          request_id: 'r11',
          method: 'POST',
          origin: 'http://localhost:3000/api/orders',
          status: 500,
          mime: 'application/json',
          elapsed_ms: 210,
          failed_error: null,
        },
      ],
    }

    const el = await mountNode(
      <BrowserDiagnosticsPanel
        diagnostics={diagnostics}
        isReady
        canOpenWorkspaceFile
        elements={[]}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
        onOpenFileInIde={openFileSpy}
        onAttachEntryToDraft={vi.fn()}
        onAttachDiagnosticsToDraft={(text) => useAppStore.getState().insertComposerText(text)}
      />,
    )
    await flush()

    // 1. Unblinded React key warning & Unexpected token preserved
    const consoleSec = el.querySelector('[data-slot="browser-diag-console"]')!
    expect(consoleSec.textContent).toContain('unique "key" prop')
    expect(consoleSec.textContent).toContain('Unexpected token')

    // 2. Exceptions: multiline V8 + loopback dev-server URL jumps to ('src/App.tsx', 42);
    //    traversal, absolute, non-loopback, percent-encoded traversal, and @fs paths remain non-clickable
    const jumpBtn = el.querySelector<HTMLButtonElement>('[data-exception-jump-path="src/App.tsx"]')!
    expect(jumpBtn).not.toBeNull()
    expect(el.querySelector('[data-exception-jump-path="../etc/passwd"]')).toBeNull()
    expect(el.querySelector('[data-exception-jump-path="/etc/passwd"]')).toBeNull()
    expect(el.querySelector('[data-exception-unsafe-location="../etc/passwd:10:1"]')).not.toBeNull()
    expect(el.querySelector('[data-exception-unsafe-location="/etc/passwd:3:1"]')).not.toBeNull()
    expect(el.querySelector('[data-exception-unsafe-location="http://evil.test/src/App.tsx:10:1"]')).not.toBeNull()
    expect(el.querySelector('[data-exception-unsafe-location="http://localhost:5173/%2e%2e/etc/passwd:1:1"]')).not.toBeNull()
    expect(el.querySelector('[data-exception-unsafe-location="http://localhost:5173/@fs/etc/passwd:1:1"]')).not.toBeNull()

    await act(async () => {
      jumpBtn.click()
    })
    expect(openFileSpy).toHaveBeenCalledTimes(1)
    expect(openFileSpy).toHaveBeenCalledWith('src/App.tsx', 42)

    // 3. Network: sanitized /api/auth?token=[REDACTED] with 4xx/5xx error highlight
    expect(el.querySelector('[data-network-url="r10"]')?.textContent).toBe('http://localhost:3000/api/auth?token=[REDACTED]')
    expect(el.querySelector('[data-network-entry="r10"]')?.getAttribute('data-network-failed')).toBe('true')
    expect(el.querySelector('[data-network-status="401"]')?.getAttribute('data-variant')).toBe('err')
    expect(el.querySelector('[data-network-status="500"]')?.getAttribute('data-variant')).toBe('err')

    // 4. INV-ADE-15 negative control: Attach Diagnostics to Chat Draft populates draft ONLY
    //    (0 send_message, 0 tool invocations, 0 auto-approvals)
    sendSpy.mockClear()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-browser-attach-diagnostics-btn]')!.click()
    })
    await flush()

    const draft = useAppStore.getState().draftsBySession[sessionId] ?? ''
    expect(draft).toContain('untrusted external data')
    expect(draft).toContain('/api/auth?token=[REDACTED]')
    expect(draft).toContain('unique "key" prop')
    expect(sendSpy.mock.calls.filter(([c]) => c.op === 'send_message')).toHaveLength(0)
    expect(sendSpy).not.toHaveBeenCalled()
  })
})

// ---------------------------------------------------------------------------
// D5: contextMenuGuard
// ---------------------------------------------------------------------------
describe('D5 · contextMenuGuard', () => {
  it('removes .monaco-editor exemption and exempts .ide-code-surface', () => {
    const monacoDiv = document.createElement('div')
    monacoDiv.className = 'monaco-editor'
    const monacoChild = document.createElement('span')
    monacoDiv.appendChild(monacoChild)
    document.body.appendChild(monacoDiv)

    const ideDiv = document.createElement('div')
    ideDiv.className = 'ide-code-surface'
    const ideChild = document.createElement('span')
    ideDiv.appendChild(ideChild)
    document.body.appendChild(ideDiv)

    const ideSlotDiv = document.createElement('div')
    ideSlotDiv.setAttribute('data-slot', 'ide-code-surface')
    const ideSlotChild = document.createElement('span')
    ideSlotDiv.appendChild(ideSlotChild)
    document.body.appendChild(ideSlotDiv)

    try {
      expect(keepsNativeMenu(monacoChild)).toBe(false)
      expect(keepsNativeMenu(ideChild)).toBe(true)
      expect(keepsNativeMenu(ideSlotChild)).toBe(true)
    } finally {
      monacoDiv.remove()
      ideDiv.remove()
      ideSlotDiv.remove()
    }
  })
})

// ---------------------------------------------------------------------------
// R1 Review Regressions: B1 (Dual-Query GitHub + switchWorktreeBranch SHA),
// B3 (ManagedProcesses zero closed list_managed_ports + separate concurrency),
// N1 (Monotonic load_session plan reconciliation), N2 (Archived readOnly),
// N3 (Create PR byte-length / control-char / base-branch pre-validation).
// ---------------------------------------------------------------------------
describe('R1 Review Regressions · B1–B3 & N1–N3', () => {
  it('B1: merges real hex-daemon dual-query pull_requests + check_runs summaries and invalidates checks/logs/watch on switchWorktreeBranch head_oid change', async () => {
    const { gitWorkspace, scopeId } = await bootstrapDemo()
    const origQuery = demo.query.bind(demo)
    const origCmd = demo.command.bind(demo)

    const allNineChecks: GitHubCheckRunSummary[] = (
      ['success', 'failure', 'timed_out', 'action_required', 'cancelled', 'stale', 'unknown', 'neutral', 'skipped'] as CheckRunConclusion[]
    ).map((c, idx) => ({
      run_id: 9101 + idx,
      pipeline_id: 'ci',
      trigger_event: 'pull_request',
      check_name: `dual-${c}`,
      attempt: 1,
      started_at_ms: 1_700_000_000_000 + idx,
      status: 'completed' as const,
      conclusion: c,
    }))

    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'fetch_git_hub_summary') {
        const res = await origQuery(req)
        if (res.op === 'git_hub_summary') {
          if (req.query.kind === 'pull_requests') {
            // Exact real hex-daemon shape: pull_requests returns check_runs: []
            return { ...res, summary: { ...res.summary, check_runs: [] } }
          }
          if (req.query.kind === 'check_runs') {
            // Exact real hex-daemon shape: check_runs returns pull_requests: []
            return { ...res, summary: { ...res.summary, pull_requests: [], check_runs: allNineChecks } }
          }
        }
        return res
      }
      return origQuery(req)
    })

    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'switch_worktree_branch') {
        const res = await origCmd(req)
        if (res.op === 'worktree_switched') {
          return { ...res, worktree: { ...res.worktree, head_oid: 'deadbeef1234567890' } }
        }
        return res
      }
      return origCmd(req)
    })

    const el = await mountNode(<WorktreeGitHubPanel workspace={gitWorkspace} />)
    await flush()

    // Both pull_requests and check_runs queries must have fired concurrently
    const summaryQueries = querySpy.mock.calls.filter(([q]) => q.op === 'fetch_git_hub_summary')
    expect(summaryQueries.some(([q]) => q.op === 'fetch_git_hub_summary' && q.query.kind === 'pull_requests')).toBe(true)
    expect(summaryQueries.some(([q]) => q.op === 'fetch_git_hub_summary' && q.query.kind === 'check_runs')).toBe(true)

    // PR #142 + all 9 check lamps (ONLY success green) + failed check log expand all render together
    expect(el.querySelector('[data-github-pr="142"]')).not.toBeNull()
    expect(el.querySelectorAll('[data-check-lamp="green"]')).toHaveLength(1)
    expect(el.querySelectorAll('[data-github-check-row]')).toHaveLength(9)

    // Expand failed check run 9102 (dual-failure) and enable watch on PR #142
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-github-check-logs-btn="9102"]')!.click()
      el.querySelector<HTMLButtonElement>('[data-github-watch-toggle="142"]')!.click()
    })
    await flush()
    expect(el.querySelector('[data-github-check-logs-pre="9102"]')).not.toBeNull()
    expect(useAppStore.getState().githubFailedCheckLogsByRunId[checkLogCacheKey('demo-org/hexagon-app', 9102)]).toBeDefined()

    // Simulate 1 auto-fix attempt used, then switchWorktreeBranch with new head_oid -> invalidates checks/logs & resets watch headSha
    await act(async () => {
      useAppStore.setState((s) => ({
        githubPrWatchByKey: {
          ...s.githubPrWatchByKey,
          ['demo-org/hexagon-app#142']: { ...s.githubPrWatchByKey['demo-org/hexagon-app#142'], attemptsUsed: 1 },
        },
      }))
      const wt = useAppStore.getState().worktreesByScope[scopeId][0]
      await useAppStore.getState().switchWorktreeBranch(wt.worktree_id, scopeId, 'feat/new-sha')
    })
    await flush()

    expect(useAppStore.getState().githubHeadShaByScope[scopeId]).toBe('deadbeef1234567890')
    expect(useAppStore.getState().githubFailedCheckLogsByRunId[checkLogCacheKey('demo-org/hexagon-app', 9102)]).toBeUndefined()
    expect(useAppStore.getState().githubSummaryByScope[scopeId]?.check_runs).toHaveLength(0)
    expect(useAppStore.getState().githubPrWatchByKey['demo-org/hexagon-app#142']).toMatchObject({
      headSha: 'deadbeef1234567890',
      attemptsUsed: 0,
    })
  })

  it('B3: silent closed hydration makes 0 list_managed_ports calls, opening fetches ports, and in-flight silent failure never swallows full-fetch error', async () => {
    const { sessionId } = await bootstrapDemo()
    const origQuery = demo.query.bind(demo)

    let rejectSilent!: (err: unknown) => void
    let failFull = false
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_managed_processes') {
        if (!failFull) {
          // First call is silent closed mount hydration; hold it open to race with opening the popover
          failFull = true
          return new Promise<QueryResponse>((_, reject) => { rejectSilent = reject })
        }
        throw new ProtocolErrorException({
          code: 'internal',
          message: 'Process registry unavailable',
          retryable: true,
          recovery_action: { kind: 'retry' },
        })
      }
      if (req.op === 'list_managed_ports') {
        return { op: 'managed_port_list', session_id: req.session_id, ports: [], scanned_at_ms: 1_700_000_000_000 }
      }
      return origQuery(req)
    })

    const el = await mountNode(<ManagedProcessesPopover sessionId={sessionId} />)
    await flush(2)

    // Closed-state silent hydration MUST make 0 list_managed_ports calls!
    expect(querySpy.mock.calls.filter(([q]) => q.op === 'list_managed_processes')).toHaveLength(1)
    expect(querySpy.mock.calls.filter(([q]) => q.op === 'list_managed_ports')).toHaveLength(0)

    // Open popover WHILE silent fetch is still in-flight -> runs separate full fetch (including list_managed_ports)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-managed-procs-trigger]')!.click()
    })
    await flush()

    // Full fetch ran list_managed_ports and surfaced error banner cleanly
    expect(querySpy.mock.calls.filter(([q]) => q.op === 'list_managed_ports')).toHaveLength(1)
    const pop = document.querySelector('[data-slot="managed-processes-popover"]')!
    expect(pop.querySelector('[data-managed-procs-error]')?.textContent).toContain('Process registry unavailable')

    // Now settle the older silent promise with a late error -> MUST NOT clear or clobber the full fetch's error banner
    await act(async () => {
      rejectSilent(new Error('late silent failure'))
    })
    await flush()
    expect(pop.querySelector('[data-managed-procs-error]')?.textContent).toContain('Process registry unavailable')
  })

  it('N1 & N2: late stale load_session snapshot cannot revert an approved plan to pending, and readOnly hides approval controls', async () => {
    const { sessionId } = await bootstrapDemo()
    const basePlan: ProposedPlanCardDto = {
      plan_id: 'plan-n1',
      session_id: sessionId,
      turn_id: 'turn-n1',
      title: 'Monotonic Plan',
      steps: [{ step_id: 's1', summary: 'Step 1', completed: false, evidence_summary: null }],
      status: 'pending',
      revision_note: null,
      created_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_001_000,
      workspace_scope_id: null,
    }
    const approvedPlan: ProposedPlanCardDto = {
      ...basePlan,
      status: 'approved',
      updated_at_ms: 1_700_000_002_000,
    }

    // Seed approved plan in store
    useAppStore.setState((s) => ({
      snapshots: {
        ...s.snapshots,
        [sessionId]: { ...s.snapshots[sessionId], proposed_plans: [approvedPlan] },
      },
      planVersionById: { ...s.planVersionById, [approvedPlan.plan_id]: approvedPlan.updated_at_ms },
    }))

    // Mock load_session returning a late stale snapshot where plan-n1 is still pending with older timestamp
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'load_session' && req.session_id === sessionId) {
        const res = await origQuery(req)
        if (res.op === 'session_loaded') {
          return { ...res, snapshot: { ...res.snapshot, proposed_plans: [basePlan] } }
        }
        return res
      }
      return origQuery(req)
    })

    await act(async () => {
      await useAppStore.getState().selectSession(sessionId)
    })
    await flush()

    const reconciled = useAppStore.getState().snapshots[sessionId]?.proposed_plans?.find((p) => p.plan_id === 'plan-n1')
    expect(reconciled?.status).toBe('approved')
    expect(reconciled?.updated_at_ms).toBe(1_700_000_002_000)

    // N2: readOnly=true (archived session) hides approval controls on pending plans
    const el = await mountNode(<ProposedPlanCard plan={basePlan} sessionId={sessionId} readOnly />)
    await flush()
    expect(el.querySelector('[data-slot="plan-review-actions"]')).toBeNull()
    expect(el.querySelector('[data-plan-approve-execute-btn]')).toBeNull()
    expect(el.querySelector('[data-plan-approve-readonly-btn]')).toBeNull()
  })

  it('N3: Create PR dialog pre-validates UTF-8 title/body caps, control chars, and invalid base_branch fail-closed', async () => {
    const { gitWorkspace } = await bootstrapDemo()
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    const el = await mountNode(<WorktreeGitHubPanel workspace={gitWorkspace} />)
    await flush()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-github-create-pr-trigger]')!.click()
    })
    await flush()

    const dialog = document.querySelector('[data-slot="github-create-pr-dialog"]')!
    const titleInput = dialog.querySelector<HTMLInputElement>('[data-pr-title-input]')!
    const baseInput = dialog.querySelector<HTMLInputElement>('[data-pr-base-input]')!
    const bodyInput = dialog.querySelector<HTMLTextAreaElement>('[data-pr-body-input]')!
    const submitBtn = dialog.querySelector<HTMLButtonElement>('[data-pr-submit-btn]')!

    // 1. Title > 256 UTF-8 bytes
    await act(async () => {
      setInputValue(titleInput, 'a'.repeat(257))
      setInputValue(baseInput, 'main')
      setInputValue(bodyInput, 'ok')
    })
    expect(dialog.querySelector('[data-pr-dialog-error]')?.textContent).toContain('256 bytes')
    expect(submitBtn.getAttribute('aria-disabled')).toBe('true')

    // 2. Title with control char (\x07)
    await act(async () => {
      setInputValue(titleInput, 'feat: bell\u0007title')
    })
    expect(dialog.querySelector('[data-pr-dialog-error]')?.textContent).toContain('control characters')
    expect(submitBtn.getAttribute('aria-disabled')).toBe('true')

    // 3. Body > 32 KiB
    await act(async () => {
      setInputValue(titleInput, 'feat: valid title')
      setInputValue(bodyInput, 'b'.repeat(32_769))
    })
    expect(dialog.querySelector('[data-pr-dialog-error]')?.textContent).toContain('32 KiB')
    expect(submitBtn.getAttribute('aria-disabled')).toBe('true')

    // 4. Invalid base_branch: leading '-', '..', and whitespace
    await act(async () => {
      setInputValue(bodyInput, 'valid body')
      setInputValue(baseInput, '-main')
    })
    expect(dialog.querySelector('[data-pr-dialog-error]')?.textContent).toContain('Base branch name is invalid')
    expect(submitBtn.getAttribute('aria-disabled')).toBe('true')

    await act(async () => {
      setInputValue(baseInput, 'main..dev')
    })
    expect(dialog.querySelector('[data-pr-dialog-error]')?.textContent).toContain('Base branch name is invalid')
    expect(submitBtn.getAttribute('aria-disabled')).toBe('true')

    await act(async () => {
      setInputValue(baseInput, 'main branch')
    })
    expect(dialog.querySelector('[data-pr-dialog-error]')?.textContent).toContain('Base branch name is invalid')
    expect(submitBtn.getAttribute('aria-disabled')).toBe('true')

    await act(async () => {
      submitBtn.click()
    })
    expect(nativeSpy.mock.calls.filter(([c]) => c.op === 'create_git_hub_pull_request')).toHaveLength(0)
  })
})
