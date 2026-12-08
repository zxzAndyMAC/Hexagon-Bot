import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { api } from '../api'
import { useUiStore } from '../store'
import type { ExecutionListPage } from '../gen/ExecutionListPage'
import type { ExecutionCursor } from '../gen/ExecutionCursor'
import i18n from '../i18n'
import { RuntimeOverview } from './RuntimeOverview'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true
let el: HTMLDivElement
let root: ReturnType<typeof createRoot>
const filter = { agent: null, stage: null, status: null, from: null, until: null, search: null }
const cursor: ExecutionCursor = { project_root: '/fixture', generation: 1, filter, watermark: 4, before: 2 }
const blank: ExecutionListPage = { rows: [], next_cursor: null, indexing: false, missing_spill: false, watermark: 4, latest_event: 4, read_at: '2026-01-01 12:00:00' }
const row = { root_turn_id: 3, agent: 'QA', stage: 'build', started_at: blank.read_at, status: 'ended', gap: null, resumes: 1, children: 0, known_cost_mc: null, unknown_costs: 0, needs_review: 0, question_id: null, question_queued: null, state_read_at: blank.read_at }
const click = (name: string) => act(async () => [...el.querySelectorAll('button')].find(b => b.textContent === name)!.click())
const mount = () => act(async () => root.render(<RuntimeOverview ready visible active />))

beforeEach(async () => {
  await i18n.changeLanguage('en')
  el = document.createElement('div')
  document.body.appendChild(el)
  root = createRoot(el)
})
afterEach(async () => {
  await act(async () => root.unmount())
  el.remove()
  vi.restoreAllMocks()
})

it('retains earlier rows on a failed continuation and retries the same cursor', async () => {
  const read = vi.spyOn(api, 'executionList')
    .mockResolvedValueOnce({ ...blank, rows: [row], next_cursor: cursor })
    .mockRejectedValueOnce(new Error('read interrupted'))
    .mockResolvedValueOnce({ ...blank, rows: [{ ...row, root_turn_id: 1, agent: 'PM' }] })
  await mount()
  await click(i18n.t('runtime.more'))
  expect(el.textContent).toContain('Showing earlier results')
  expect(el.querySelector('tbody')?.textContent).toContain('QA')
  await act(async () => el.querySelector<HTMLButtonElement>('[role="alert"] button')!.click())
  expect(read.mock.calls[2][0].cursor).toEqual(cursor)
  expect(el.querySelectorAll('tbody tr')).toHaveLength(2)
  expect(el.textContent).not.toContain('Showing earlier results')
})

it('discards a late unfiltered response and distinguishes an empty project from no matches', async () => {
  let resolve!: (page: ExecutionListPage) => void
  const slow = new Promise<ExecutionListPage>(done => { resolve = done })
  vi.spyOn(api, 'executionList').mockResolvedValueOnce(blank).mockReturnValueOnce(slow).mockResolvedValueOnce(blank)
  await mount()
  expect(el.textContent).toContain('No runs yet')
  await click(i18n.t('usage.refresh'))
  const status = el.querySelector<HTMLSelectElement>('select[aria-label="Status"]')!
  await act(async () => { status.value = 'failed'; status.dispatchEvent(new Event('change', { bubbles: true })) })
  await act(async () => resolve({ ...blank, rows: [row] }))
  expect(el.textContent).toContain(i18n.t('settingsUi.noMatches'))
  expect(el.querySelector('table')).toBeNull()
})


it('keeps the update hint on old pages when a terminal arrives without a new turn', async () => {
  const facts = useUiStore.getState().timelineFacts
  try {
    vi.spyOn(api, 'executionList').mockResolvedValueOnce({ ...blank, rows: [row], next_cursor: cursor })
      .mockResolvedValueOnce({ ...blank, latest_event: 6 })
      .mockResolvedValueOnce({ ...blank, latest_event: 6, watermark: 6, rows: [row] })
    await mount()
    await act(async () => useUiStore.setState({ timelineFacts: { ...facts, latest_event_id: 6, latest_turn_start_id: 3 } as NonNullable<typeof facts> }))
    expect(el.textContent).toContain(i18n.t('runtime.newRows'))
    await click(i18n.t('runtime.more'))
    expect(el.textContent).toContain(i18n.t('runtime.newRows'))
    await click(i18n.t('runtime.newRows'))
    expect(el.textContent).not.toContain(i18n.t('runtime.newRows'))
  } finally { await act(async () => useUiStore.setState({ timelineFacts: facts })) }
})
