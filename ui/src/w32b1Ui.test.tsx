// Wave 3.2B-1 Comprehensive Real-Store + UI + DemoTransport Regression Suite (<= 580 lines).
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { GroupTask, GroupTaskComment, QueryRequest, QueryResponse, SessionSummary } from '@hexagon/protocol-ts'
import '@/i18n'
import i18n from '@/i18n'
import { App } from '@/App'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { TooltipProvider } from '@/components/ui/tooltip'
import { GroupTasksDrawer } from '@/components/chat/GroupTasksDrawer'
import { renderHighlightedSnippet } from '@/lib/highlightSnippet'
import { ContextRingTrigger } from '@/components/chat/ContextWindowPopover'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let container: HTMLDivElement | null = null
let demo: DemoTransport

const flush = (ms = 20) => act(async () => { await new Promise<void>((r) => setTimeout(r, ms)) })

async function actReturn<R>(fn: () => Promise<R>): Promise<R> {
  let out!: R
  await act(async () => {
    out = await fn()
  })
  return out
}

async function mountApp(macOverride = true): Promise<HTMLDivElement> {
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(
      <TooltipProvider>
        <App autoBootstrap={false} macOverride={macOverride} />
      </TooltipProvider>,
    )
  })
  await flush()
  return container
}

function setNativeInputValue(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set
  setter?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

function getRetryButtons(errBox: Element): HTMLButtonElement[] {
  return Array.from(errBox.querySelectorAll('button')).filter((b) => /retry/i.test(b.textContent ?? ''))
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
})

afterEach(async () => {
  if (root) {
    await act(async () => { root!.unmount() })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('W32B1-UI: Group Tasks Persistent Board, Slice & B2 Escape Guard', () => {
  it('renders 4-state grouping, D42-2 projection, CRUD, conflict refresh, +1 comment_count, zero dual-track, and Escape keeps task detail open', async () => {
    const legacyKey = ['local', 'GroupTasks'].join('')
    expect(legacyKey in useAppStore.getState()).toBe(false)

    const group = useAppStore.getState().groups.find((g) => g.group_id === 'group-core')!
    const memberBots = useAppStore.getState().bots.filter((b) => group.member_bot_ids.includes(b.bot_id))

    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
    await act(async () => {
      root!.render(
        <TooltipProvider>
          <GroupTasksDrawer open={true} group={group} sessionId="sess-demo-repo" memberBots={memberBots} onClose={() => {}} />
        </TooltipProvider>,
      )
    })
    await flush(30)

    expect(container.querySelector('[data-task-bucket="in_progress"]')).not.toBeNull()
    expect(container.querySelector('[data-task-bucket="needs_you"]')).not.toBeNull()
    expect(container.querySelector('[data-task-bucket="planned"]')).not.toBeNull()
    expect(container.querySelector('[data-task-bucket="closed"]')).toBeNull()
    expect(container.querySelector('[data-task-live-projection="gtask-seed-inprog"]')?.textContent).toContain('Running vitest regression suite')

    const closedToggle = container.querySelector<HTMLInputElement>('[data-group-tasks-include-closed]')!
    await act(async () => { closedToggle.click() })
    await flush(30)
    expect(container.querySelector('[data-task-bucket="closed"]')).not.toBeNull()

    let created: GroupTask | null = null
    await act(async () => {
      created = await useAppStore.getState().createGroupTask({
        groupId: group.group_id,
        sessionId: 'sess-demo-repo',
        title: 'Verify persistent stream sync',
        doneMeans: 'Updates appear live',
        status: 'planned',
        priority: 'high',
        ownerBotId: 'bot-coder',
      })
    })
    expect(created).not.toBeNull()
    expect(created!.rev).toBe(1)

    await act(async () => {
      await demo.command({ op: 'update_group_task', task_id: created!.task_id, expected_rev: 1, title: 'Server updated title' })
    })
    await flush(20)
    let conflictRes: GroupTask | null = null
    await act(async () => {
      conflictRes = await useAppStore.getState().updateGroupTask({ taskId: created!.task_id, expectedRev: 1, title: 'Stale client edit' })
    })
    expect(conflictRes).toBeNull()
    expect(useAppStore.getState().groupTasksById[created!.task_id]?.title).toBe('Server updated title')
    expect(useAppStore.getState().toasts.some((t) => t.code === 'conflict')).toBe(true)

    const countBeforeComment = useAppStore.getState().groupTasksById[created!.task_id]?.comment_count ?? 0
    const cmt: GroupTaskComment | null = await actReturn(() =>
      useAppStore.getState().addGroupTaskComment(created!.task_id, 'Looks good!'),
    )
    await flush(20)
    expect(cmt?.author_kind).toBe('user')
    expect(useAppStore.getState().groupTasksById[created!.task_id]?.comment_count).toBe(countBeforeComment + 1)

    // B2: Escape inside title or done_means editor closes ONLY the editor without mutating or leaving task detail
    const taskCard = container.querySelector<HTMLButtonElement>(`[data-group-task-card="${created!.task_id}"]`)!
    expect(taskCard).not.toBeNull()
    await act(async () => { taskCard.click() })
    await flush(20)
    expect(container.querySelector('[data-slot="group-task-detail"]')).not.toBeNull()

    const editTitleBtn = container.querySelector<HTMLButtonElement>('[data-task-edit-title-btn]')!
    await act(async () => { editTitleBtn.click() })
    const titleInput = container.querySelector<HTMLInputElement>('[data-task-title-input]')!
    expect(titleInput).not.toBeNull()
    await act(async () => {
      setNativeInputValue(titleInput, 'Unsaved Escape Draft')
      titleInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    await flush(20)
    expect(container.querySelector('[data-task-title-input]')).toBeNull()
    expect(useAppStore.getState().groupTasksById[created!.task_id]?.title).toBe('Server updated title')
    expect(container.querySelector('[data-slot="group-task-detail"]')).not.toBeNull()

    const editDoneBtn = container.querySelector<HTMLButtonElement>('[data-task-edit-done-means-btn]')!
    await act(async () => { editDoneBtn.click() })
    const doneInput = container.querySelector<HTMLTextAreaElement>('[data-task-done-means-input]')!
    expect(doneInput).not.toBeNull()
    await act(async () => {
      setNativeInputValue(doneInput, 'Unsaved done means')
      doneInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    await flush(20)
    expect(container.querySelector('[data-task-done-means-input]')).toBeNull()
    expect(container.querySelector('[data-slot="group-task-detail"]')).not.toBeNull()

    const currentRev = useAppStore.getState().groupTasksById[created!.task_id]!.rev
    let deleted = false
    await act(async () => {
      deleted = await useAppStore.getState().deleteGroupTask(created!.task_id, currentRev)
    })
    expect(deleted).toBe(true)
    expect(useAppStore.getState().groupTasksById[created!.task_id]).toBeUndefined()
  })
})

describe('W32B1-UI: GlobalSearchModal (Cmd+Shift+F) & Safe UTF-16 Highlights', () => {
  it('opens on Cmd+Shift+F, disables unbound current_workspace scope, slices CJK + emoji UTF-16 safely, drops stale responses, and jumps to [data-entry-seq]', async () => {
    const createdSess = await useAppStore.getState().createNewSession(
      { kind: 'direct_bot', bot_id: 'bot-architect' },
      { kind: 'unbound' },
      'CJK Emoji Search Session',
    )
    expect(createdSess).not.toBeNull()
    await useAppStore.getState().sendMessage(createdSess!.session_id, '🚀 权限检查验证 <b>not-html</b> 结束')
    await flush(60)

    await mountApp(true)

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'F', metaKey: true, shiftKey: true, bubbles: true }))
    })
    await flush(20)
    expect(useAppStore.getState().searchModalOpen).toBe(true)
    expect(document.querySelector('[data-slot="global-search-modal"]')).not.toBeNull()
    expect(document.querySelector<HTMLButtonElement>('[data-search-scope="current_workspace"]')?.disabled).toBe(true)

    const input = document.querySelector<HTMLInputElement>('[data-global-search-input]')!
    await act(async () => { setNativeInputValue(input, '权限') })
    await flush(250)

    expect(useAppStore.getState().searchHits.length).toBeGreaterThan(0)
    const snippetEl = document.querySelector('[data-search-hit-snippet]')!
    expect(snippetEl.querySelector('mark')?.textContent).toBe('权限')
    expect(snippetEl.querySelector('b')).toBeNull()

    const emojiSnippet = '🚀 权限 ok'
    const rendered = renderHighlightedSnippet(emojiSnippet, [
      { start_utf16: 3, end_utf16: 5 },
      { start_utf16: 4, end_utf16: 5 },
    ])
    const host = document.createElement('div')
    const r2 = createRoot(host)
    await act(async () => { r2.render(<div>{rendered}</div>) })
    expect(host.textContent).toBe(emojiSnippet)
    expect(host.querySelectorAll('mark').length).toBe(1)
    expect(host.querySelector('mark')?.textContent).toBe('权限')
    await act(async () => r2.unmount())

    let resolveSlow!: (res: QueryResponse) => void
    const origQuery = demo.query.bind(demo)
    let callNum = 0
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'search_history') {
        callNum += 1
        if (callNum === 1) return new Promise<QueryResponse>((resolve) => { resolveSlow = resolve })
      }
      return origQuery(req)
    })
    let slowP!: Promise<unknown>
    await act(async () => {
      useAppStore.setState({ searchQuery: 'slow-query' })
      slowP = useAppStore.getState().executeHistorySearch({ append: false, queryOverride: 'slow-query' })
      useAppStore.setState({ searchQuery: '权限' })
      await useAppStore.getState().executeHistorySearch({ append: false, queryOverride: '权限' })
    })
    await act(async () => {
      resolveSlow({
        op: 'history_search_results',
        hits: [{
          session_id: 'stale-sess',
          session_title: 'Stale Result',
          target: { kind: 'direct_bot', bot_id: 'bot-architect' },
          doc_kind: 'title',
          seq: 0,
          snippet: 'Stale',
          highlight_ranges: [],
          timestamp_ms: 1,
        }],
        total_hits: 1,
        has_more: false,
        elapsed_ms: 99,
      })
      await slowP
    })
    expect(useAppStore.getState().searchHits.every((h) => h.session_id !== 'stale-sess')).toBe(true)

    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    await flush(40)
    expect(useAppStore.getState().searchModalOpen).toBe(false)
    expect(useAppStore.getState().activeSessionId).toBe(createdSess!.session_id)
    expect(document.querySelector(`[data-entry-seq="${useAppStore.getState().highlightedMessageSeq?.seq ?? 1}"]`)).not.toBeNull()
  })
})

describe('W32B1-UI: 5 Session Deep Management Ops', () => {
  it('supports ForkSession, EditAndRegenerate, RetryLastTurn, DeleteSession (preserving usageReport), and fail-closed ExportSessionMarkdown', async () => {
    await useAppStore.getState().selectSession('sess-demo-repo')
    await flush(30)
    const origSnapshotBefore = structuredClone(useAppStore.getState().snapshots['sess-demo-repo'])
    const origEntryCount = origSnapshotBefore.entries.length

    const forked = await useAppStore.getState().forkSession('sess-demo-repo', 1, 'Forked Branch')
    expect(forked?.parent_session_id).toBe('sess-demo-repo')
    expect(forked?.forked_from_seq).toBe(1)
    expect(useAppStore.getState().activeSessionId).toBe(forked!.session_id)

    await mountApp(true)
    const pill = document.querySelector<HTMLButtonElement>('[data-branch-lineage-pill]')!
    expect(pill?.dataset.parentSessionId).toBe('sess-demo-repo')
    await act(async () => { pill.click() })
    await flush(30)
    expect(useAppStore.getState().activeSessionId).toBe('sess-demo-repo')

    const branch: SessionSummary | null = await actReturn(() =>
      useAppStore.getState().editAndRegenerate({
        sessionId: 'sess-demo-repo',
        targetUserSeq: 1,
        newText: 'Edited immutable prompt',
      }),
    )
    await flush(60)
    expect(branch?.parent_session_id).toBe('sess-demo-repo')
    expect(useAppStore.getState().snapshots['sess-demo-repo'].entries.length).toBe(origEntryCount)
    expect(useAppStore.getState().snapshots['sess-demo-repo'].entries[0].kind).toEqual(origSnapshotBefore.entries[0].kind)

    let retrySess: SessionSummary | null = null
    await act(async () => {
      retrySess = await useAppStore.getState().createNewSession({ kind: 'direct_bot', bot_id: 'bot-architect' }, { kind: 'unbound' }, 'Retry Session')
      await useAppStore.getState().sendMessage(retrySess!.session_id, 'please trigger_error now')
    })
    await flush(60)
    expect(useAppStore.getState().sessionErrors[retrySess!.session_id]).toBeDefined()
    let retried = false
    await act(async () => {
      retried = await useAppStore.getState().retryLastTurn(retrySess!.session_id)
    })
    await flush(60)
    expect(retried).toBe(true)
    expect(useAppStore.getState().sessionErrors[retrySess!.session_id]).toBeUndefined()

    let exported!: { filename: string; markdown: string; sha256: string }
    await act(async () => {
      exported = await useAppStore.getState().exportSessionMarkdown('sess-demo-repo', { maxBytes: 40 })
    })
    expect(exported.filename.endsWith('.md')).toBe(true)
    expect(exported.markdown).toContain('Inspect the transport layer')
    expect(exported.markdown).not.toContain('/Users/')

    const origQuery = demo.query.bind(demo)
    const stallSpy = vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'export_session_markdown') {
        return Promise.resolve({
          op: 'session_markdown_chunk',
          session_id: req.session_id,
          suggested_filename: 'stalled.md',
          content_sha256: 'a'.repeat(64),
          total_bytes: 100,
          offset: 0,
          markdown_chunk: '',
          next_offset: 0,
          done: false,
        })
      }
      return origQuery(req)
    })
    await act(async () => {
      await expect(useAppStore.getState().exportSessionMarkdown('sess-demo-repo')).rejects.toThrow()
    })
    stallSpy.mockRestore()

    const usageBefore = useAppStore.getState().usageReport
    const deleteBtn = document.querySelector<HTMLButtonElement>(`[data-delete-session-btn="${forked!.session_id}"]`)!
    await act(async () => { deleteBtn.click() })
    await flush(20)
    expect(document.querySelector('[data-slot="delete-session-dialog"] [data-slot="delete-session-ledger-note"]')).not.toBeNull()
    const confirmBtn = document.querySelector<HTMLButtonElement>('[data-confirm-delete-session-btn]')!
    await act(async () => { confirmBtn.click() })
    await flush(30)
    expect(useAppStore.getState().sessions.some((s) => s.session_id === forked!.session_id)).toBe(false)
    expect(useAppStore.getState().usageReport).toEqual(usageBefore)
    const searchAfterDelete = await demo.query({ op: 'search_history', query: 'Forked Branch', include_archived: true })
    expect(searchAfterDelete.op === 'history_search_results' ? searchAfterDelete.hits.length : -1).toBe(0)
  })
})

describe('W32B1-UI: ContextWindowPopover Policy & .hexignore Shield + setClient Cleanup', () => {
  it('fetches GetWorkspaceContextPolicy strictly on-demand, renders .hexignore fail-closed alert, and resets all 4 slices + splitPaneSessionIds=[]', async () => {
    const querySpy = vi.spyOn(demo, 'query')
    demo.w32b.setWorkspacePolicyOverride('sess-demo-repo', {
      hexignore_status: { kind: 'error', reason: '.hexignore exceeds 32 KiB limit (fail-closed)' },
    })

    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
    await act(async () => {
      root!.render(
        <TooltipProvider>
          <ContextRingTrigger
            sessionId="sess-demo-repo"
            workspaceKey="scope-demo-repo"
            usage={{
              used_tokens: 40_000,
              window_tokens: 200_000,
              auto_compact_threshold_pct: 80,
              breakdown: { system_rules: 5000, mcp_schemas: 3000, memory: 2000, conversation: 20000, output_reserve: 10000 },
            }}
            onCompact={async () => true}
          />
        </TooltipProvider>,
      )
    })
    await flush(20)
    expect(querySpy.mock.calls.filter(([req]) => req.op === 'get_workspace_context_policy').length).toBe(0)

    const trigger = container.querySelector<HTMLButtonElement>('[data-context-ring-trigger]')!
    await act(async () => { trigger.click() })
    await flush(30)
    expect(querySpy.mock.calls.filter(([req]) => req.op === 'get_workspace_context_policy').length).toBe(1)

    const policySection = document.querySelector('[data-slot="workspace-policy-section"]')
    expect(policySection?.textContent).toContain('AGENTS.md')
    expect(policySection?.textContent).not.toContain('/Users/')
    expect(document.querySelector('[data-slot="hexignore-error-alert"] [data-hexignore-error-reason]')?.textContent).toContain('32 KiB')

    await act(async () => {
      useAppStore.setState({
        searchModalOpen: true,
        searchQuery: 'dirty-query',
        highlightedMessageSeq: { sessionId: 'sess-demo-repo', seq: 1 },
        sessionDeepOpPending: 'fork:sess-demo-repo',
        exportProgress: { sessionId: 'sess-demo-repo', chunks: 3 },
        splitPaneSessionIds: ['sess-demo-repo'],
      })
      await useAppStore.getState().setClient(new DemoTransport({ streamDelayMs: 0 }))
    })
    const st = useAppStore.getState()
    expect(st.groupTasksById).toEqual({})
    expect(st.groupTaskIdsByGroup).toEqual({})
    expect(st.activeGroupTasksSubGroupId).toBeNull()
    expect(st.searchModalOpen).toBe(false)
    expect(st.searchQuery).toBe('')
    expect(st.searchHits).toEqual([])
    expect(st.highlightedMessageSeq).toBeNull()
    expect(st.sessionDeepOpPending).toBeNull()
    expect(st.exportProgress).toBeNull()
    expect(st.workspacePolicyBySession).toEqual({})
    expect(st.splitPaneSessionIds).toEqual([])
  })
})

describe('W32B1-UI: B1 InlineError Retry Routing & Inline Edit Draft Retention', () => {
  it('routes turn failures to retry_last_turn, pre-send failures to send_message, suppresses non-retryable/unknown_side_effect, and preserves inline edit draft on failure', async () => {
    await useAppStore.getState().selectSession('sess-demo-repo')
    await flush(20)
    await mountApp(true)

    const cmdSpy = vi.spyOn(demo, 'command')

    // 1. Turn failure (with turn_id + retryable: true): renders 1 [data-retry-last-turn-btn] and clicking dispatches retry_last_turn
    demo.w32b.markSessionFailed('sess-demo-repo', false)
    const completedRepoSnap = useAppStore.getState().snapshots['sess-demo-repo']!
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          'sess-demo-repo': {
            ...completedRepoSnap,
            head_seq: completedRepoSnap.head_seq + 1,
            entries: [
              ...completedRepoSnap.entries,
              {
                seq: completedRepoSnap.head_seq + 1,
                session_id: 'sess-demo-repo',
                timestamp_ms: Date.now(),
                kind: {
                  kind: 'user_message',
                  text: 'Retryable failed turn prompt',
                  attachments: [],
                  mentions: [],
                },
              },
            ],
          },
        },
        sessionErrors: {
          'sess-demo-repo': {
            session_id: 'sess-demo-repo',
            turn_id: 'turn-failed-1',
            error: { code: 'rate_limited', message: 'Rate limited', retryable: true, recovery_action: { kind: 'none' } },
          },
        },
      }))
    })
    const turnErrBox = document.querySelector('[data-slot="session-inline-error"]')!
    expect(turnErrBox.querySelectorAll('[data-retry-last-turn-btn]').length).toBe(1)
    expect(getRetryButtons(turnErrBox).length).toBe(1)
    await act(async () => {
      turnErrBox.querySelector<HTMLButtonElement>('[data-retry-last-turn-btn]')!.click()
    })
    await flush(60)
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'retry_last_turn')).toBe(true)

    // 2. unknown_side_effect_in_flight: renders 0 retry buttons
    await act(async () => {
      useAppStore.setState({
        recoveryQueue: null,
        sessionErrors: {
          'sess-demo-repo': {
            session_id: 'sess-demo-repo',
            turn_id: 'turn-unknown-1',
            error: { code: 'unknown_side_effect_in_flight', message: 'Unknown side effect', retryable: false, recovery_action: { kind: 'none' } },
          },
        },
      })
    })
    const unknownBox = document.querySelector('[data-slot="session-inline-error"]')!
    expect(unknownBox.querySelectorAll('[data-retry-last-turn-btn]').length).toBe(0)
    expect(getRetryButtons(unknownBox).length).toBe(0)

    // 3. Pre-send failure (completed session, no turn_id, retryable: true + restored draft): renders 1 non-turn retry button dispatching send_message (NOT retry_last_turn)
    cmdSpy.mockClear()
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          'sess-demo-repo': completedRepoSnap,
        },
        draftsBySession: { ...s.draftsBySession, 'sess-demo-repo': 'Resend restored draft' },
        sessionErrors: {
          'sess-demo-repo': {
            session_id: 'sess-demo-repo',
            error: { code: 'backend_unavailable', message: 'Transient send failure', retryable: true, recovery_action: { kind: 'retry' } },
          },
        },
      }))
    })
    const preSendBox = document.querySelector('[data-slot="session-inline-error"]')!
    expect(preSendBox.querySelectorAll('[data-retry-last-turn-btn]').length).toBe(0)
    const preSendRetryBtns = getRetryButtons(preSendBox)
    expect(preSendRetryBtns.length).toBe(1)
    await act(async () => { preSendRetryBtns[0].click() })
    await flush(60)
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'send_message')).toBe(true)
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'retry_last_turn')).toBe(false)

    // 4. Non-retryable pre-send block (secret_redaction_blocked, no turn_id, retryable: false): renders 0 retry buttons
    await act(async () => {
      useAppStore.setState({
        sessionErrors: {
          'sess-demo-repo': {
            session_id: 'sess-demo-repo',
            error: { code: 'secret_redaction_blocked', message: 'Secret detected', retryable: false, recovery_action: { kind: 'none' } },
          },
        },
      })
    })
    const blockedBox = document.querySelector('[data-slot="session-inline-error"]')!
    expect(blockedBox.querySelectorAll('[data-retry-last-turn-btn]').length).toBe(0)
    expect(getRetryButtons(blockedBox).length).toBe(0)

    // 5. Inline edit preserves draft and stays open when editAndRegenerate fails (returns null)
    const origCmd = demo.command.bind(demo)
    cmdSpy.mockImplementation((req) => {
      if (req.op === 'edit_and_regenerate') return Promise.reject(new Error('Simulated branch failure'))
      return origCmd(req)
    })
    const editBtn = document.querySelector<HTMLButtonElement>('[data-entry-seq="1"] [data-msg-edit-regen]')!
    await act(async () => { editBtn.click() })
    const textarea = document.querySelector<HTMLTextAreaElement>('[data-edit-regen-textarea]')!
    await act(async () => { setNativeInputValue(textarea, 'Preserved draft text on failure') })
    await act(async () => { document.querySelector<HTMLButtonElement>('[data-edit-regen-submit]')!.click() })
    await flush(20)
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'edit_and_regenerate')).toBe(true)
    expect(document.querySelector('[data-slot="inline-edit-regenerate"]')).not.toBeNull()
    expect(document.querySelector<HTMLTextAreaElement>('[data-edit-regen-textarea]')?.value).toBe('Preserved draft text on failure')
  })
})
