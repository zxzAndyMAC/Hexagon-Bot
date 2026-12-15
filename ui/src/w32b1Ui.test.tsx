// Wave 3.2B-1 Comprehensive Real-Store + UI + DemoTransport Regression Suite (<= 530 lines).
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { QueryRequest, QueryResponse } from '@hexagon/protocol-ts'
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

beforeEach(async () => {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('W32B1-UI: Group Tasks Persistent Board & Slice', () => {
  it('renders 4-state grouping, D42-2 live projection, CRUD, expected_rev conflict refresh, live stream, and zero client dual-track state', async () => {
    // 0. Zero dual-track client task array on store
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
          <GroupTasksDrawer
            open={true}
            group={group}
            sessionId="sess-demo-repo"
            memberBots={memberBots}
            onClose={() => {}}
          />
        </TooltipProvider>,
      )
    })
    await flush(30)

    // 1. Active 3 buckets rendered, D42-2 live projection visible for in_progress task
    expect(container.querySelector('[data-task-bucket="in_progress"]')).not.toBeNull()
    expect(container.querySelector('[data-task-bucket="needs_you"]')).not.toBeNull()
    expect(container.querySelector('[data-task-bucket="planned"]')).not.toBeNull()
    expect(container.querySelector('[data-task-bucket="closed"]')).toBeNull()
    const liveProj = container.querySelector('[data-task-live-projection="gtask-seed-inprog"]')
    expect(liveProj?.textContent).toContain('Running vitest regression suite')

    // 2. Toggle includeClosed -> closed bucket appears with done task
    const closedToggle = container.querySelector<HTMLInputElement>('[data-group-tasks-include-closed]')!
    await act(async () => {
      closedToggle.click()
    })
    await flush(30)
    expect(container.querySelector('[data-task-bucket="closed"]')).not.toBeNull()

    // 3. Create task + add comment + live stream external mutation
    const created = await useAppStore.getState().createGroupTask({
      groupId: group.group_id,
      sessionId: 'sess-demo-repo',
      title: 'Verify persistent stream sync',
      doneMeans: 'Updates appear live',
      status: 'planned',
      priority: 'high',
      ownerBotId: 'bot-coder',
    })
    expect(created).not.toBeNull()
    expect(created!.rev).toBe(1)

    // 4. Optimistic lock conflict test: bump rev on daemon directly, then call updateGroupTask with stale rev
    await demo.command({
      op: 'update_group_task',
      task_id: created!.task_id,
      expected_rev: 1,
      title: 'Server updated title',
    })
    await flush(20)
    // Stream updated store to rev 2; now deliberately send stale expectedRev=1
    const conflictRes = await useAppStore.getState().updateGroupTask({
      taskId: created!.task_id,
      expectedRev: 1,
      title: 'Stale client edit',
    })
    expect(conflictRes).toBeNull()
    // Store refreshed authoritative server title + surfaced conflict notice toast
    expect(useAppStore.getState().groupTasksById[created!.task_id]?.title).toBe('Server updated title')
    expect(useAppStore.getState().toasts.some((t) => t.code === 'conflict')).toBe(true)

    // 5. Add comment while subscribed to StreamTopic::GroupTasks -> comment_count increments by EXACTLY +1 (not +2!)
    const countBeforeComment = useAppStore.getState().groupTasksById[created!.task_id]?.comment_count ?? 0
    const cmt = await useAppStore.getState().addGroupTaskComment(created!.task_id, 'Looks good!')
    await flush(20)
    expect(cmt?.author_kind).toBe('user')
    expect(useAppStore.getState().groupTasksById[created!.task_id]?.comment_count).toBe(countBeforeComment + 1)
    const currentRev = useAppStore.getState().groupTasksById[created!.task_id]!.rev
    const deleted = await useAppStore.getState().deleteGroupTask(created!.task_id, currentRev)
    expect(deleted).toBe(true)
    expect(useAppStore.getState().groupTasksById[created!.task_id]).toBeUndefined()
  })
})

describe('W32B1-UI: GlobalSearchModal (Cmd+Shift+F) & Safe UTF-16 Highlights', () => {
  it('opens on Cmd+Shift+F, slices CJK + emoji UTF-16 highlights safely with zero raw HTML, drops stale responses, and jumps to [data-entry-seq]', async () => {
    // Seed a session with CJK + emoji content for UTF-16 surrogate safety
    const createdSess = await useAppStore.getState().createNewSession(
      { kind: 'direct_bot', bot_id: 'bot-architect' },
      { kind: 'unbound' },
      'CJK Emoji Search Session',
    )
    expect(createdSess).not.toBeNull()
    await useAppStore.getState().sendMessage(createdSess!.session_id, '🚀 权限检查验证 <b>not-html</b> 结束')
    await flush(60)

    await mountApp(true)

    // 1. Press Cmd+Shift+F -> opens GlobalSearchModal; unbound active session disables current_workspace scope button
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'F', metaKey: true, shiftKey: true, bubbles: true }))
    })
    await flush(20)
    expect(useAppStore.getState().searchModalOpen).toBe(true)
    expect(document.querySelector('[data-slot="global-search-modal"]')).not.toBeNull()
    const currentWsBtn = document.querySelector<HTMLButtonElement>('[data-search-scope="current_workspace"]')
    expect(currentWsBtn?.disabled).toBe(true)

    // 2. Execute CJK search and check <mark> + escaped raw HTML text (pure React nodes)
    const input = document.querySelector<HTMLInputElement>('[data-global-search-input]')!
    await act(async () => {
      setNativeInputValue(input, '权限')
    })
    await flush(250)

    const hits = useAppStore.getState().searchHits
    expect(hits.length).toBeGreaterThan(0)
    const snippetEl = document.querySelector('[data-search-hit-snippet]')!
    expect(snippetEl.querySelector('mark')?.textContent).toBe('权限')
    expect(snippetEl.querySelector('b')).toBeNull() // HTML tags rendered as literal text, never injected

    // Pure helper unit check with emoji surrogate pair (🚀 is 2 UTF-16 code units: indices 0..2)
    const emojiSnippet = '🚀 权限 ok'
    const rendered = renderHighlightedSnippet(emojiSnippet, [
      { start_utf16: 3, end_utf16: 5 },
      { start_utf16: 4, end_utf16: 5 }, // overlapping range merges cleanly
    ])
    const host = document.createElement('div')
    const r2 = createRoot(host)
    await act(async () => {
      r2.render(<div>{rendered}</div>)
    })
    expect(host.textContent).toBe(emojiSnippet)
    expect(host.querySelectorAll('mark').length).toBe(1)
    expect(host.querySelector('mark')?.textContent).toBe('权限')
    await act(async () => r2.unmount())

    // 3. Monotonic request-seq race guard: slow outdated response MUST be dropped
    let resolveSlow!: (res: QueryResponse) => void
    const origQuery = demo.query.bind(demo)
    let callNum = 0
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'search_history') {
        callNum += 1
        if (callNum === 1) {
          return new Promise<QueryResponse>((resolve) => {
            resolveSlow = resolve
          })
        }
      }
      return origQuery(req)
    })
    useAppStore.setState({ searchQuery: 'slow-query' })
    const slowP = useAppStore.getState().executeHistorySearch({ append: false, queryOverride: 'slow-query' })
    useAppStore.setState({ searchQuery: '权限' })
    const fastP = useAppStore.getState().executeHistorySearch({ append: false, queryOverride: '权限' })
    await fastP
    resolveSlow({
      op: 'history_search_results',
      hits: [
        {
          session_id: 'stale-sess',
          session_title: 'Stale Result',
          target: { kind: 'direct_bot', bot_id: 'bot-architect' },
          doc_kind: 'title',
          seq: 0,
          snippet: 'Stale',
          highlight_ranges: [],
          timestamp_ms: 1,
        },
      ],
      total_hits: 1,
      has_more: false,
      elapsed_ms: 99,
    })
    await slowP
    expect(useAppStore.getState().searchHits.every((h) => h.session_id !== 'stale-sess')).toBe(true)

    // 4. Press Enter on first hit -> closes modal, switches to session, highlights [data-entry-seq]
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    await flush(40)
    expect(useAppStore.getState().searchModalOpen).toBe(false)
    expect(useAppStore.getState().activeSessionId).toBe(createdSess!.session_id)
    const seqEl = document.querySelector(`[data-entry-seq="${useAppStore.getState().highlightedMessageSeq?.seq ?? 1}"]`)
    expect(seqEl).not.toBeNull()
  })
})

describe('W32B1-UI: 5 Session Deep Management Ops', () => {
  it('supports ForkSession (+ parent lineage badge jump), EditAndRegenerate (immutable branch), RetryLastTurn, DeleteSession (preserves usageReport), and fail-closed ExportSessionMarkdown', async () => {
    await useAppStore.getState().selectSession('sess-demo-repo')
    await flush(30)
    const origSnapshotBefore = structuredClone(useAppStore.getState().snapshots['sess-demo-repo'])
    const origEntryCount = origSnapshotBefore.entries.length

    // 1. ForkSession + ChatHeader branch lineage pill jump
    const forked = await useAppStore.getState().forkSession('sess-demo-repo', 1, 'Forked Branch')
    expect(forked).not.toBeNull()
    expect(forked!.parent_session_id).toBe('sess-demo-repo')
    expect(forked!.forked_from_seq).toBe(1)
    expect(useAppStore.getState().activeSessionId).toBe(forked!.session_id)

    await mountApp(true)
    const pill = document.querySelector<HTMLButtonElement>('[data-branch-lineage-pill]')
    expect(pill).not.toBeNull()
    expect(pill?.dataset.parentSessionId).toBe('sess-demo-repo')
    await act(async () => {
      pill!.click()
    })
    await flush(30)
    expect(useAppStore.getState().activeSessionId).toBe('sess-demo-repo')

    // 2. EditAndRegenerate creates immutable branch without mutating source session
    const branch = await useAppStore.getState().editAndRegenerate({
      sessionId: 'sess-demo-repo',
      targetUserSeq: 1,
      newText: 'Edited immutable prompt',
    })
    await flush(60)
    expect(branch).not.toBeNull()
    expect(branch!.parent_session_id).toBe('sess-demo-repo')
    expect(useAppStore.getState().snapshots['sess-demo-repo'].entries.length).toBe(origEntryCount)
    expect(useAppStore.getState().snapshots['sess-demo-repo'].entries[0].kind).toEqual(origSnapshotBefore.entries[0].kind)

    // 3. RetryLastTurn retries failed turn cleanly
    const retrySess = await useAppStore.getState().createNewSession(
      { kind: 'direct_bot', bot_id: 'bot-architect' },
      { kind: 'unbound' },
      'Retry Session',
    )
    await useAppStore.getState().sendMessage(retrySess!.session_id, 'please trigger_error now')
    await flush(60)
    expect(useAppStore.getState().sessionErrors[retrySess!.session_id]).toBeDefined()
    const retried = await useAppStore.getState().retryLastTurn(retrySess!.session_id)
    await flush(60)
    expect(retried).toBe(true)
    expect(useAppStore.getState().sessionErrors[retrySess!.session_id]).toBeUndefined()

    // 4. ExportSessionMarkdown multi-chunk assembly + fail-closed guard on stalled !done chunk
    const exported = await useAppStore.getState().exportSessionMarkdown('sess-demo-repo', { maxBytes: 40 })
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
    await expect(useAppStore.getState().exportSessionMarkdown('sess-demo-repo')).rejects.toThrow()
    stallSpy.mockRestore()

    // 5. DeleteSession two-step AlertDialog confirmation removes from list & search while preserving usageReport
    const usageBefore = useAppStore.getState().usageReport
    const deleteBtn = document.querySelector<HTMLButtonElement>(`[data-delete-session-btn="${forked!.session_id}"]`)!
    expect(deleteBtn).not.toBeNull()
    await act(async () => {
      deleteBtn.click()
    })
    await flush(20)
    const dialog = document.querySelector('[data-slot="delete-session-dialog"]')
    expect(dialog).not.toBeNull()
    expect(dialog?.querySelector('[data-slot="delete-session-ledger-note"]')).not.toBeNull()

    const confirmBtn = document.querySelector<HTMLButtonElement>('[data-confirm-delete-session-btn]')!
    await act(async () => {
      confirmBtn.click()
    })
    await flush(30)
    expect(useAppStore.getState().sessions.some((s) => s.session_id === forked!.session_id)).toBe(false)
    expect(useAppStore.getState().usageReport).toEqual(usageBefore)
    const searchAfterDelete = await demo.query({ op: 'search_history', query: 'Forked Branch', include_archived: true })
    expect(searchAfterDelete.op === 'history_search_results' ? searchAfterDelete.hits.length : -1).toBe(0)
  })
})

describe('W32B1-UI: ContextWindowPopover Policy & .hexignore Fail-Closed Shield + setClient Cleanup', () => {
  it('fetches GetWorkspaceContextPolicy strictly on-demand on open, renders instructions & .hexignore error alert, and resets all 4 slices + splitPaneSessionIds=[] on setClient', async () => {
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

    // Strictly on-demand: ZERO get_workspace_context_policy queries while closed
    const callsWhileClosed = querySpy.mock.calls.filter(([req]) => req.op === 'get_workspace_context_policy')
    expect(callsWhileClosed.length).toBe(0)

    // Open popover -> fetches policy once and renders instruction files + fail-closed alert
    const trigger = container.querySelector<HTMLButtonElement>('[data-context-ring-trigger]')!
    await act(async () => {
      trigger.click()
    })
    await flush(30)

    const callsAfterOpen = querySpy.mock.calls.filter(([req]) => req.op === 'get_workspace_context_policy')
    expect(callsAfterOpen.length).toBe(1)

    const policySection = document.querySelector('[data-slot="workspace-policy-section"]')
    expect(policySection).not.toBeNull()
    expect(policySection?.textContent).toContain('AGENTS.md')
    expect(policySection?.textContent).not.toContain('/Users/')
    const errAlert = document.querySelector('[data-slot="hexignore-error-alert"]')
    expect(errAlert).not.toBeNull()
    expect(errAlert?.querySelector('[data-hexignore-error-reason]')?.textContent).toContain('32 KiB')

    // setClient cleanup: resets all 4 new slices + splitPaneSessionIds: []
    useAppStore.setState({
      searchModalOpen: true,
      searchQuery: 'dirty-query',
      highlightedMessageSeq: { sessionId: 'sess-demo-repo', seq: 1 },
      sessionDeepOpPending: 'fork:sess-demo-repo',
      exportProgress: { sessionId: 'sess-demo-repo', chunks: 3 },
      splitPaneSessionIds: ['sess-demo-repo'],
    })
    const freshDemo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(freshDemo)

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

describe('W32B1-UI: Pre-Review Fix Regressions (InlineError single retry, unknown_side_effect guard, inline edit draft retention)', () => {
  it('renders exactly 1 retry button on retryable InlineError, 0 on unknown_side_effect_in_flight, and preserves inline edit draft on failed editAndRegenerate', async () => {
    await useAppStore.getState().selectSession('sess-demo-repo')
    await flush(20)
    await mountApp(true)

    // 1. Retryable InlineError renders EXACTLY 1 retry button ([data-retry-last-turn-btn], zero duplicate onRetry button)
    await act(async () => {
      useAppStore.setState({
        sessionErrors: {
          'sess-demo-repo': {
            session_id: 'sess-demo-repo',
            error: {
              code: 'rate_limited',
              message: 'Rate limited',
              retryable: true,
              recovery_action: { kind: 'none' },
            },
          },
        },
      })
    })
    const errBox = document.querySelector('[data-slot="session-inline-error"]')!
    expect(errBox).not.toBeNull()
    expect(errBox.querySelectorAll('[data-retry-last-turn-btn]').length).toBe(1)
    const retryButtons = Array.from(errBox.querySelectorAll('button')).filter((b) =>
      /retry/i.test(b.textContent ?? ''),
    )
    expect(retryButtons.length).toBe(1)

    // 2. unknown_side_effect_in_flight renders 0 retry buttons
    await act(async () => {
      useAppStore.setState({
        sessionErrors: {
          'sess-demo-repo': {
            session_id: 'sess-demo-repo',
            error: {
              code: 'unknown_side_effect_in_flight',
              message: 'Unknown side effect in flight',
              retryable: false,
              recovery_action: { kind: 'none' },
            },
          },
        },
      })
    })
    const errBoxUnknown = document.querySelector('[data-slot="session-inline-error"]')!
    expect(errBoxUnknown.querySelectorAll('[data-retry-last-turn-btn]').length).toBe(0)
    const retryButtonsUnknown = Array.from(errBoxUnknown.querySelectorAll('button')).filter((b) =>
      /retry/i.test(b.textContent ?? ''),
    )
    expect(retryButtonsUnknown.length).toBe(0)

    // 3. Inline edit preserves draft and stays open when editAndRegenerate fails (returns null)
    const origCmd = demo.command.bind(demo)
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation((req) => {
      if (req.op === 'edit_and_regenerate') {
        return Promise.reject(new Error('Simulated branch failure'))
      }
      return origCmd(req)
    })
    const editBtn = document.querySelector<HTMLButtonElement>('[data-entry-seq="1"] [data-msg-edit-regen]')!
    expect(editBtn).not.toBeNull()
    await act(async () => {
      editBtn.click()
    })
    const textarea = document.querySelector<HTMLTextAreaElement>('[data-edit-regen-textarea]')!
    expect(textarea).not.toBeNull()
    await act(async () => {
      setNativeInputValue(textarea, 'Preserved draft text on failure')
    })
    const submitBtn = document.querySelector<HTMLButtonElement>('[data-edit-regen-submit]')!
    await act(async () => {
      submitBtn.click()
    })
    await flush(20)
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'edit_and_regenerate')).toBe(true)
    expect(document.querySelector('[data-slot="inline-edit-regenerate"]')).not.toBeNull()
    expect(document.querySelector<HTMLTextAreaElement>('[data-edit-regen-textarea]')?.value).toBe(
      'Preserved draft text on failure',
    )
  })
})
