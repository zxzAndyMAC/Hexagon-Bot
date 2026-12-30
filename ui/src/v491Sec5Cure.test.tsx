// V491-PREAUDIT-UI §5 + §5B Regression Suite:
// - INV-V49-SEC5-01 (UI): Real stderr/fatal tail from `Native command failed (exit_code=128): fatal: ...`
//   is preserved verbatim (NEVER replaced by toolCard.noCommandOutput); bare empty exit code still
//   localizes to toolCard.noCommandOutput; failed native_command with payload == null renders as
//   monospaced `$ <cmd>` with 0 FileTypeIcon and 0 clickable file link (real file-tool links intact).
// - INV-V49-SEC5-04: Single-chat approval wait (and idle repo) with unmanaged linked worktree
//   `destructive_git_blocked: true` and `active_turn_count: 0` unlocks Create/Rename/Save/Trash
//   with 0 busy banner.
// - INV-V49-SEC5-05: Sibling active session / specialist on same workspace keeps editor locked and
//   displays honest 7-locale multi-session busy explanation when current session is waiting approval
//   (sanitizing legacy "Offline demo" and emitting 0 raw UUIDs).
// - INV-V49-SEC5-06: AI busy disables and guards `trash` ("移至废纸篓") in IdeTreeContextMenu and
//   IdeEditorPane handler (file & directory).
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type {
  ActiveRunEntry,
  CommandRequest,
  CommandResponse,
  NeedsYouEntry,
  QueryRequest,
  QueryResponse,
  SessionSummary,
  ToolReceiptSummary,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { localizeToolReceiptSummary } from '@/lib/formatProtocolError'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { deriveWorkspaceTurnActivityState } from '@/stores/workspaceWorkbenchSlice'
import { IdeTreeContextMenu } from '@/components/views/ide/IdeTreeContextMenu'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { TooltipProvider } from '@/components/ui/tooltip'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const ALL_LOCALES = [
  ['en', enLocale],
  ['es', esLocale],
  ['fr', frLocale],
  ['ja', jaLocale],
  ['pt', ptLocale],
  ['zh-CN', zhCnLocale],
  ['zh-TW', zhTwLocale],
] as const

const LATIN_LOCALES = new Set(['en', 'es', 'fr', 'pt'])
const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

let root: Root | null = null
let host: HTMLElement | null = null

async function mountNode(node: ReactNode): Promise<HTMLElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

async function flushMicrotasks(): Promise<void> {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
}

async function setupDemoStore(lang: 'zh-CN' | 'en' = 'zh-CN'): Promise<DemoTransport> {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await i18n.changeLanguage(lang)
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  return demo
}

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
  vi.restoreAllMocks()
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('V491-PREAUDIT-UI §5 + §5B (INV-V49-SEC5-01/04/05/06)', () => {
  it('INV-V49-SEC5-01 (UI): preserves real stderr/fatal tail, keeps noCommandOutput strictly for empty output, and renders payload==null native_command as monospaced $ <cmd> with 0 FileTypeIcon / file link', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    const realFatal =
      "Native command failed (exit_code=128): fatal: Unable to create '/repo/.git/index.lock': Operation not permitted."
    const formattedWithPrefix = localizeToolReceiptSummary(realFatal, { failed: true })
    expect(formattedWithPrefix).toContain('执行失败（退出码 128）')
    expect(formattedWithPrefix).toContain("fatal: Unable to create '/repo/.git/index.lock': Operation not permitted.")
    expect(formattedWithPrefix).not.toContain(zhCnLocale.toolCard.noCommandOutput)
    expect(formattedWithPrefix).not.toContain('Native command failed')

    // Tail mentioning "command exited with" must NOT be mangled by boilerplate stripping
    const nestedExitTail =
      'Native command failed (exit_code=128): fatal: hook command exited with status 128 in linked repo'
    const formattedNested = localizeToolReceiptSummary(nestedExitTail, {
      failed: true,
      omitExitCodePrefix: true,
    })
    expect(formattedNested).toBe('fatal: hook command exited with status 128 in linked repo')
    expect(formattedNested).not.toContain(zhCnLocale.toolCard.noCommandOutput)

    // Truly empty bare exit code and ACP no-output still localize to toolCard.noCommandOutput
    const bareEmpty = localizeToolReceiptSummary('Native command failed (exit_code=1)', { failed: true })
    expect(bareEmpty).toContain('执行失败（退出码 1）')
    expect(bareEmpty).toContain(zhCnLocale.toolCard.noCommandOutput)

    const bareColonEmpty = localizeToolReceiptSummary('Native command failed (exit_code=128):   ', {
      failed: true,
      omitExitCodePrefix: true,
    })
    expect(bareColonEmpty).toBe(zhCnLocale.toolCard.noCommandOutput)

    const acpEmpty = localizeToolReceiptSummary('No output from the command.', { failed: true })
    expect(acpEmpty).toBe(zhCnLocale.toolCard.noCommandOutput)

    // RichToolReceiptCard: failed native_command with payload==null renders `$ <cmd>` (0 FileTypeIcon, 0 clickable file link)
    const onOpenFile = vi.fn()
    const failedCmdReceipt: ToolReceiptSummary = {
      call_id: 'call-sec5-git-128',
      tool_name: 'native_command',
      tier: 'write_or_command_card',
      status: 'failed',
      summary: realFatal,
      affected_target: "git add -- 规格.md && git commit -m 'save'",
      payload: null,
    }
    // Control: real file-tool receipt with payload==null preserves clickable file link + FileTypeIcon
    const fileToolReceipt: ToolReceiptSummary = {
      call_id: 'call-sec5-file-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'committed',
      summary: 'Native workspace edit: src/app.ts',
      affected_target: 'src/app.ts',
      payload: null,
    }

    const el = await mountNode(
      <div>
        <RichToolReceiptCard
          receipt={failedCmdReceipt}
          turnId="turn-sec5-1"
          sessionId="sess-sec5"
          forcedExpanded
          onOpenFile={onOpenFile}
        />
        <RichToolReceiptCard
          receipt={fileToolReceipt}
          turnId="turn-sec5-1"
          sessionId="sess-sec5"
          forcedExpanded
          onOpenFile={onOpenFile}
        />
      </div>,
    )

    const cmdCard = el.querySelector<HTMLElement>('[data-tool-call-id="call-sec5-git-128"]')!
    expect(cmdCard).not.toBeNull()
    const cmdDetails = cmdCard.querySelector<HTMLElement>('[data-tool-details="call-sec5-git-128"]')!
    const cmdCode = cmdDetails.querySelector<HTMLElement>('[data-tool-command-target]')!
    expect(cmdCode).not.toBeNull()
    expect(cmdCode.tagName).toBe('CODE')
    expect(cmdCode.textContent?.trim()).toBe("$ git add -- 规格.md && git commit -m 'save'")
    // 0 FileTypeIcon imgs or clickable file buttons inside details
    expect(cmdDetails.querySelectorAll('button')).toHaveLength(0)
    expect(cmdDetails.querySelectorAll('img[data-icon]')).toHaveLength(0)
    // Real stderr preserved verbatim, 0 "命令未产生输出", exit code deduplicated (exactly 1 occurrence)
    const cmdCardText = cmdCard.textContent ?? ''
    expect(cmdCardText).toContain("fatal: Unable to create '/repo/.git/index.lock': Operation not permitted.")
    expect(cmdCardText).not.toContain(zhCnLocale.toolCard.noCommandOutput)
    expect(cmdCardText.match(/执行失败（退出码 128）/g) ?? []).toHaveLength(1)

    // Real file-tool card still renders clickable button + FileTypeIcon and invokes onOpenFile
    const fileCard = el.querySelector<HTMLElement>('[data-tool-call-id="call-sec5-file-1"]')!
    const fileDetails = fileCard.querySelector<HTMLElement>('[data-tool-details="call-sec5-file-1"]')!
    const fileBtn = fileDetails.querySelector<HTMLButtonElement>('button')!
    expect(fileBtn).not.toBeNull()
    expect(fileBtn.textContent).toBe('src/app.ts')
    expect(fileDetails.querySelector('img[data-icon]')).not.toBeNull()
    await act(async () => {
      fileBtn.click()
    })
    expect(onOpenFile).toHaveBeenCalledWith('src/app.ts')
  })

  it('INV-V49-SEC5-04: single-chat approval wait and idle repo with unmanaged linked worktree (destructive_git_blocked:true, active_turn_count:0) unlock Create/Rename/Save/Trash with 0 busy banner', async () => {
    const demo = await setupDemoStore('zh-CN')
    const st = useAppStore.getState()
    const gitSess = st.sessions.find((s) => s.workspace.kind === 'git_repo')!
    if (gitSess.workspace.kind !== 'git_repo') throw new Error('expected git_repo workspace')
    const scopeId = gitSess.workspace.scope_id
    demo.upsertDemoWorkspaceFileForTest('notes.md', '# Initial\n')

    const unmanagedWorktree: WorktreeSummary = {
      worktree_id: 'wt-unmanaged-ext',
      workspace_scope_id: scopeId,
      kind: 'managed_worktree',
      branch_name: 'external-branch',
      display_label: 'external-branch',
      lifecycle: { kind: 'active' },
      head_oid: 'abcdef0123456789',
      active_turn_count: 0,
      destructive_git_blocked: true,
      active_leases: [],
    }

    // Pure derivation: idle repo with destructive_git_blocked:true & active_turn_count:0 -> completely unlocked
    const idleExternalState = deriveWorkspaceTurnActivityState({
      scopeId,
      activeSessionId: gitSess.session_id,
      sessions: [gitSess],
      snapshots: {},
      liveTurns: {},
      liveTurnsBySession: {},
      activeRuns: [],
      needsYouEntries: [],
      worktreesByScope: { [scopeId]: [unmanagedWorktree] },
    })
    expect(idleExternalState).toEqual({
      isActiveTurnRunning: false,
      isApprovalWaitOnly: false,
      isAiStreamingOutput: false,
      currentSessionWaitingApproval: false,
      siblingBusySessionNames: [],
      siblingBusySessionCount: 0,
    })

    // Single-chat waiting approval + unmanaged worktree -> unlocked (0 busy banner), Create/Rename/Save/Trash all enabled
    const waitingRun: ActiveRunEntry = {
      session_id: gitSess.session_id,
      turn_id: 'turn-wait-single',
      bot_id: 'bot-1',
      session_title: gitSess.title,
      phase: 'waiting_approval',
      started_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    }

    const writeSpy = vi.fn()
    const inspectTrashSpy = vi.fn()
    const origCmd = demo.command.bind(demo)
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'write_workspace_file') writeSpy(req)
      return origCmd(req)
    })
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'inspect_workspace_entry_for_trash') {
        inspectTrashSpy(req)
        return {
          op: 'workspace_entry_trash_info',
          scope_id: scopeId,
          info: {
            rel_path: req.rel_path,
            is_dir: false,
            is_symlink: false,
            descendant_count: 0,
            count_capped: false,
          },
        }
      }
      return origQuery(req)
    })

    await act(async () => {
      await useAppStore.getState().selectSession(gitSess.session_id)
      await useAppStore.getState().openWorkspaceFile(gitSess.session_id, scopeId, 'notes.md')
      useAppStore.getState().updateIdeDraft('notes.md', '# Updated during approval wait\n')
      useAppStore.getState().setIdeTreeCollapsed(false)
      useAppStore.setState({
        activeRuns: [waitingRun],
        liveTurns: {},
        liveTurnsBySession: {},
        needsYouEntries: [],
        worktreesByScope: { [scopeId]: [unmanagedWorktree] },
      })
    })

    const el = await mountNode(<IdeEditorPane />)
    await flushMicrotasks()

    expect(el.querySelector('[data-ide-ai-busy-banner]')).toBeNull()
    expect(el.querySelector<HTMLButtonElement>('[data-ide-tree-new-file]')!.getAttribute('aria-disabled')).not.toBe('true')

    // Save succeeds
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-save-btn]')!.click()
    })
    await flushMicrotasks()
    expect(writeSpy).toHaveBeenCalledTimes(1)

    // Context menu Rename & Trash are both enabled and Trash proceeds to inspect
    const fileRow = el.querySelector<HTMLButtonElement>('[data-ide-tree-item="notes.md"]')!
    expect(fileRow).not.toBeNull()
    await act(async () => {
      fileRow.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, clientX: 40, clientY: 80 }))
    })
    const renameItem = el.querySelector<HTMLButtonElement>('[data-ide-ctx-action="rename"]')!
    const trashItem = el.querySelector<HTMLButtonElement>('[data-ide-ctx-action="trash"]')!
    expect(renameItem.disabled).toBe(false)
    expect(trashItem.disabled).toBe(false)

    await act(async () => {
      trashItem.click()
    })
    await flushMicrotasks()
    expect(inspectTrashSpy).toHaveBeenCalledTimes(1)
  })

  it('INV-V49-SEC5-05: sibling active session keeps workspace locked, sanitizes Offline demo / raw UUIDs, and renders honest 7-locale multi-session busy explanation when current session is waiting approval', async () => {
    const demo = await setupDemoStore('zh-CN')
    const st = useAppStore.getState()
    const gitSess = st.sessions.find((s) => s.workspace.kind === 'git_repo')!
    if (gitSess.workspace.kind !== 'git_repo') throw new Error('expected git_repo workspace')
    const scopeId = gitSess.workspace.scope_id
    demo.upsertDemoWorkspaceFileForTest('src/index.ts', 'export const ok = true;\n')

    const siblingNamed: SessionSummary = {
      ...gitSess,
      session_id: 'sess-sibling-named',
      title: '潮岸四九',
      is_running: true,
    }
    const siblingDemo: SessionSummary = {
      ...gitSess,
      session_id: 'sess-sibling-demo',
      title: 'Offline demo',
      is_running: true,
    }
    const siblingUuid: SessionSummary = {
      ...gitSess,
      session_id: 'sess-sibling-uuid',
      title: '0195a1b2-c3d4-7000-8000-111122223333',
      is_running: true,
    }

    const pendingApprovalReceipt: ToolReceiptSummary = {
      call_id: 'call-apr-wait',
      tool_name: 'native_command',
      tier: 'write_or_command_card',
      status: 'running',
      summary: 'Awaiting user approval',
      affected_target: 'git status',
      payload: {
        kind: 'approval',
        approval_id: 'apr-wait-1',
        tool_name: 'native_command',
        target: 'git status',
        tier: 'l2',
        requires_host_approval_receipt: false,
        resolution: null,
      },
    }

    // 1. Pure derivation with liveTurnsBySession + Offline demo + raw UUID sibling sanitization
    const derivedMulti = deriveWorkspaceTurnActivityState({
      scopeId,
      activeSessionId: gitSess.session_id,
      sessions: [gitSess, siblingNamed, siblingDemo, siblingUuid],
      snapshots: {},
      liveTurns: {},
      liveTurnsBySession: {
        [gitSess.session_id]: {
          'turn-cur-wait': { turn_id: 'turn-cur-wait', tool_receipts: [pendingApprovalReceipt] },
        },
        [siblingNamed.session_id]: {
          'turn-sib-1': { turn_id: 'turn-sib-1', tool_receipts: [] },
        },
        [siblingDemo.session_id]: {
          'turn-sib-2': { turn_id: 'turn-sib-2', tool_receipts: [] },
        },
        [siblingUuid.session_id]: {
          'turn-sib-3': { turn_id: 'turn-sib-3', tool_receipts: [] },
        },
      },
      activeRuns: [],
      needsYouEntries: [],
      worktreesByScope: {},
    })
    expect(derivedMulti.isActiveTurnRunning).toBe(true)
    expect(derivedMulti.isApprovalWaitOnly).toBe(false)
    expect(derivedMulti.isAiStreamingOutput).toBe(true)
    expect(derivedMulti.currentSessionWaitingApproval).toBe(true)
    expect(derivedMulti.siblingBusySessionCount).toBe(3)
    expect(derivedMulti.siblingBusySessionNames).toContain('潮岸四九')
    expect(derivedMulti.siblingBusySessionNames).toContain(zhCnLocale.sidebar.newChat)
    expect(derivedMulti.siblingBusySessionNames.join(' ')).not.toContain('Offline demo')
    expect(derivedMulti.siblingBusySessionNames.join(' ')).not.toContain('0195a1b2-c3d4-7000-8000-111122223333')

    // 2. Same-group multi-turn via liveTurnsBySession (1 specialist waiting approval + 1 specialist running)
    const needsYouWait: NeedsYouEntry = {
      item_id: 'ny-group-wait',
      rev: 1,
      severity: 'medium',
      title: 'Approval',
      summary: 'cmd',
      workspace_scope_id: scopeId,
      requires_host_approval_receipt: false,
      created_at_ms: Date.now(),
      detail: {
        kind: 'tool_approval',
        session_id: gitSess.session_id,
        turn_id: 'turn-spec-wait',
        approval_id: 'apr-spec-1',
        tool_name: 'native_command',
        target: 'npm test',
        tier: 'l2',
        requires_host_approval_receipt: false,
      },
    }
    const derivedSameGroup = deriveWorkspaceTurnActivityState({
      scopeId,
      activeSessionId: gitSess.session_id,
      sessions: [gitSess],
      snapshots: {},
      liveTurns: {},
      liveTurnsBySession: {
        [gitSess.session_id]: {
          'turn-spec-wait': { turn_id: 'turn-spec-wait', tool_receipts: [pendingApprovalReceipt] },
          'turn-spec-run': { turn_id: 'turn-spec-run', tool_receipts: [] },
        },
      },
      activeRuns: [],
      needsYouEntries: [needsYouWait],
      worktreesByScope: {},
    })
    expect(derivedSameGroup.isAiStreamingOutput).toBe(true)
    expect(derivedSameGroup.currentSessionWaitingApproval).toBe(true)
    expect(derivedSameGroup.siblingBusySessionNames).toEqual([])

    // 3. IdeEditorPane renders honest named multi-session busy banner when sibling is running while current waits approval
    await act(async () => {
      await useAppStore.getState().selectSession(gitSess.session_id)
      useAppStore.setState((s) => ({
        sessions: [...s.sessions.filter((x) => x.session_id !== siblingNamed.session_id), siblingNamed],
        activeRuns: [
          {
            session_id: gitSess.session_id,
            turn_id: 'turn-cur-wait',
            bot_id: 'bot-1',
            session_title: gitSess.title,
            phase: 'waiting_approval',
            started_at_ms: Date.now(),
            updated_at_ms: Date.now(),
          },
          {
            session_id: siblingNamed.session_id,
            turn_id: 'turn-sib-run',
            bot_id: 'bot-2',
            session_title: '潮岸四九',
            phase: 'streaming',
            started_at_ms: Date.now(),
            updated_at_ms: Date.now(),
          },
        ],
        liveTurns: {},
        liveTurnsBySession: {},
      }))
    })

    const el = await mountNode(<IdeEditorPane />)
    await flushMicrotasks()
    const banner = el.querySelector<HTMLElement>('[data-ide-ai-busy-banner]')!
    expect(banner).not.toBeNull()
    expect(banner.getAttribute('data-ide-busy-reason')).toBe('sibling_active')
    expect(banner.textContent).toContain('潮岸四九')
    expect(banner.textContent).toContain('等待你的审批')
    expect(banner.textContent).not.toBe(zhCnLocale.ide.aiStreamingBusyBanner)

    // 4. All 7 locales define both new keys with 0 FORBIDDEN_RE and 0 Latin CJK leaks
    const sec5bKeys = [
      'aiSiblingBusyWhileApprovalBanner',
      'aiSiblingBusyWhileApprovalBannerNamed',
      'aiStreamingBusyActionHint',
    ] as const
    for (const [lang, loc] of ALL_LOCALES) {
      for (const k of sec5bKeys) {
        const val = loc.ide[k]
        expect(typeof val, `${lang}.ide.${k} must exist`).toBe('string')
        expect(val.trim().length, `${lang}.ide.${k} must be non-empty`).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(val), `${lang}.ide.${k} hit FORBIDDEN_RE: ${val}`).toBe(false)
        if (LATIN_LOCALES.has(lang)) {
          expect(CJK_RE.test(val), `${lang}.ide.${k} leaked CJK: ${val}`).toBe(false)
        }
      }
      expect(loc.ide.aiSiblingBusyWhileApprovalBannerNamed).toContain('{{sessions}}')
    }
  })

  it('INV-V49-SEC5-06: AI busy disables and guards trash ("移至废纸篓") in IdeTreeContextMenu (file & dir) and IdeEditorPane handler', async () => {
    const demo = await setupDemoStore('zh-CN')
    const st = useAppStore.getState()
    const gitSess = st.sessions.find((s) => s.workspace.kind === 'git_repo')!
    if (gitSess.workspace.kind !== 'git_repo') throw new Error('expected git_repo workspace')
    demo.upsertDemoWorkspaceFileForTest('src/app.ts', 'export const a = 1;\n')

    // 1. Direct IdeTreeContextMenu check for BOTH file and directory targets when aiBusy=true
    const onAction = vi.fn()
    const fileMenuEl = await mountNode(
      <IdeTreeContextMenu
        open
        x={20}
        y={20}
        target={{ kind: 'file', relPath: 'src/app.ts', name: 'app.ts' }}
        aiBusy={true}
        aiBusyHint={zhCnLocale.ide.aiStreamingBusyActionHint}
        onAction={onAction}
        onClose={() => {}}
      />,
    )
    const fileTrashBtn = fileMenuEl.querySelector<HTMLButtonElement>('[data-ide-ctx-action="trash"]')!
    expect(fileTrashBtn).not.toBeNull()
    expect(fileTrashBtn.disabled).toBe(true)
    expect(fileTrashBtn.title).toBe(zhCnLocale.ide.aiStreamingBusyActionHint)
    await act(async () => {
      fileTrashBtn.click()
    })
    expect(onAction).not.toHaveBeenCalled()

    const dirMenuEl = await mountNode(
      <IdeTreeContextMenu
        open
        x={20}
        y={20}
        target={{ kind: 'directory', relPath: 'src', name: 'src' }}
        aiBusy={true}
        aiBusyHint={zhCnLocale.ide.aiStreamingBusyActionHint}
        onAction={onAction}
        onClose={() => {}}
      />,
    )
    const dirTrashBtn = dirMenuEl.querySelector<HTMLButtonElement>('[data-ide-ctx-action="trash"]')!
    expect(dirTrashBtn.disabled).toBe(true)
    expect(dirTrashBtn.title).toBe(zhCnLocale.ide.aiStreamingBusyActionHint)

    // 2. IdeEditorPane integration: while AI is streaming, context-menu Trash is disabled & handler never calls inspect/trash
    const inspectTrashSpy = vi.fn()
    const trashCmdSpy = vi.fn()
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'inspect_workspace_entry_for_trash') inspectTrashSpy(req)
      return origQuery(req)
    })
    vi.spyOn(demo, 'trashWorkspaceEntry').mockImplementation(async (args) => {
      trashCmdSpy(args)
    })

    await act(async () => {
      await useAppStore.getState().selectSession(gitSess.session_id)
      useAppStore.getState().setIdeTreeCollapsed(false)
      useAppStore.setState({
        activeRuns: [
          {
            session_id: gitSess.session_id,
            turn_id: 'turn-stream-busy',
            bot_id: 'bot-1',
            session_title: gitSess.title,
            phase: 'streaming',
            started_at_ms: Date.now(),
            updated_at_ms: Date.now(),
          },
        ],
        liveTurns: {},
        liveTurnsBySession: {},
        needsYouEntries: [],
      })
    })

    const paneEl = await mountNode(<IdeEditorPane />)
    await flushMicrotasks()
    const dirRow = paneEl.querySelector<HTMLButtonElement>('[data-ide-tree-item="src"]')!
    expect(dirRow).not.toBeNull()
    await act(async () => {
      dirRow.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, clientX: 50, clientY: 90 }))
    })
    const paneTrashBtn = paneEl.querySelector<HTMLButtonElement>('[data-ide-ctx-action="trash"]')!
    expect(paneTrashBtn).not.toBeNull()
    expect(paneTrashBtn.disabled).toBe(true)
    expect(paneTrashBtn.title).toBe(zhCnLocale.ide.aiStreamingBusyActionHint)
    await act(async () => {
      paneTrashBtn.click()
    })
    await flushMicrotasks()
    expect(inspectTrashSpy).not.toHaveBeenCalled()
    expect(trashCmdSpy).not.toHaveBeenCalled()
  })
})
