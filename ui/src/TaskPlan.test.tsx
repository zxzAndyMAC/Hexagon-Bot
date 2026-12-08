import { buildRows } from './timelineModel'
import type { TimelineItem } from './api'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { beforeEach, afterEach, expect, it, vi } from 'vitest'
import i18n from './i18n'
import { api } from './api'
import { useUiStore } from './store'
import { TaskPlan } from './components/TaskPlan'
import { planStates, taskProgressFixture } from './taskProgressFixture'
import { planAnchors, timelinePlanAnchors, readProgress, type PlanScope } from './taskProgress'
import { taskCloseoutNote } from './taskCloseout'
import type { TaskProgressSnapshot } from './gen/TaskProgressSnapshot'
;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true
let div: HTMLDivElement, root: Root, scope: PlanScope
beforeEach(async () => {
  await i18n.changeLanguage('en')
  const epoch = useUiStore.getState().projectEpoch + 1
  useUiStore.setState({ projectRoot: '/paper', projectEpoch: epoch })
  scope = { project: '/paper', epoch, agent: 'a0', root: 31 }
  div = document.createElement('div')
  document.body.append(div)
  root = createRoot(div)
})
afterEach(async () => {
  await act(async () => root.unmount())
  div.remove()
  vi.restoreAllMocks()
})
function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((done) => {
    resolve = done
  })
  return { promise, resolve }
}
const req = () => ({
  expected_project_root: scope.project,
  agent_id: scope.agent,
  activation_root_turn_id: scope.root,
})
async function show(mark: number, active = true) {
  await act(async () => {
    root.render(<TaskPlan scope={scope} mark={mark} active={active} />)
  })
}
it('maps the frozen state matrix, preserves raw agent text and separates child lifecycle from manual counts', async () => {
  for (const [i, state] of planStates.entries()) {
    const fixture = taskProgressFixture(req(), state)
    vi.spyOn(api, 'taskProgress').mockResolvedValue(fixture)
    scope = { ...scope, root: scope.root + 1 }
    fixture.activation_root_turn_id = scope.root
    await show(i, state !== 'history')
    const trigger = div.querySelector<HTMLButtonElement>('[data-slot=trace-collapsible-trigger]')
    if (state === 'empty') {
      expect(trigger).toBeNull()
      continue
    }
    expect(trigger).not.toBeNull()
    if (state === 'history') expect(trigger?.getAttribute('aria-expanded')).toBe('false')
    if (state === 'unverified') {
      expect(div.textContent).toContain('Progress unverified')
      expect(div.textContent).not.toContain('0 of 0')
    }
    if (state === 'blocked') expect(div.textContent).toContain('Waiting for the blue cartridge')
    if (state === 'stopped') {
      expect(div.textContent).toContain('1 of 2')
      expect(div.textContent).toContain('Owner withdrew')
    }
    if (state === 'child') {
      expect(div.textContent).toContain('1 of 1')
      expect(div.textContent).toContain('Child return unconfirmed')
    }
    expect(div.querySelector('button button,button a')).toBeNull()
  }
})
it('drops late or lower-watermark responses, retains the last confirmed values and a user collapse across virtualization', async () => {
  const original = taskProgressFixture(req(), 'active')
  vi.spyOn(api, 'taskProgress').mockResolvedValue(original)
  await show(1)
  const button = () => div.querySelector<HTMLButtonElement>('[data-slot=trace-collapsible-trigger]')!
  button().focus()
  await act(async () => button().click())
  expect(document.activeElement).toBe(button())
  const slow = deferred<TaskProgressSnapshot>()
  vi.mocked(api.taskProgress).mockReturnValueOnce(slow.promise)
  let waiting: Promise<void>
  await act(async () => {
    waiting = readProgress(scope, 2)
  })
  const newer = {
    ...original,
    confirmed_event_id: 80,
    entries: original.entries.map((e) => ({ ...e, title: 'Latest print state' })),
  }
  vi.mocked(api.taskProgress).mockResolvedValue(newer)
  await show(3)
  await act(async () => {
    slow.resolve(original)
    await waiting
  })
  vi.mocked(api.taskProgress).mockResolvedValue(original)
  await show(4)
  await act(async () => root.render(null))
  await show(4)
  expect(button().getAttribute('aria-expanded')).toBe('false')
  await act(async () => button().click())
  expect(div.textContent).toContain('Latest print state')
  vi.mocked(api.taskProgress).mockResolvedValue(taskProgressFixture(req(), 'unverified'))
  await show(5)
  expect(div.textContent).toContain('Last confirmed progress')
  expect(button().textContent).not.toContain('Agent completed')
})
it('discards a response when the same local IDs belong to a reopened project', async () => {
  const old = taskProgressFixture(req(), 'active')
  const late = deferred<TaskProgressSnapshot>()
  vi.spyOn(api, 'taskProgress').mockReturnValueOnce(late.promise)
  await show(2)
  scope = { ...scope, project: '/other', epoch: scope.epoch + 1 }
  await act(async () => useUiStore.setState({ projectRoot: scope.project, projectEpoch: scope.epoch }))
  vi.mocked(api.taskProgress).mockResolvedValue(taskProgressFixture(req(), 'empty'))
  await show(3)
  await act(async () => late.resolve(old))
  expect(div.textContent).not.toContain('colour proof')
  expect(div.querySelector('[data-slot=trace]')).toBeNull()
})
it('anchors a paged activation once across resumptions and keeps another instance separate', () => {
  const span = {
    agent_id: 'a0',
    start_id: 4,
    end_id: 9,
    started_at: '',
    ended_at: '',
    failed: false,
    tool_call_count: 1,
    task_root_id: 4,
  }
  const turns = [
    span,
    { ...span, start_id: 25, end_id: null },
    { ...span, agent_id: 'a1', start_id: 11, task_root_id: 11, end_id: 21 },
  ]
  const rows = [
    { id: 8, agent: 'a0' },
    { id: 20, agent: 'a1' },
    { id: 28, agent: 'a0' },
  ]
  expect([...planAnchors(turns, rows).keys()]).toEqual([28, 20])
  expect(planAnchors(turns, rows.slice(2)).get(28)).toEqual({ agent: 'a0', root: 4, active: true, turn: 25 })
  expect(taskCloseoutNote(i18n.t.bind(i18n), { availability: 'unverified', counts: null })).toContain(
    'could not be verified',
  )
})

it('keeps the first expansion when a turn ends, and preserves a child-only turn without a manual count', async () => {
  const first = taskProgressFixture(req(), 'active')
  vi.spyOn(api, 'taskProgress').mockResolvedValue(first)
  await show(1, true)
  await show(2, false)
  expect(div.querySelector('[data-slot=trace-collapsible-trigger]')?.getAttribute('aria-expanded')).toBe(
    'true',
  )
  const only = taskProgressFixture(req(), 'child')
  only.entries = only.entries.filter((e) => e.kind === 'subagent')
  only.counts!.done = 0
  vi.mocked(api.taskProgress).mockResolvedValue(only)
  await show(3, false)
  expect(div.querySelector('[data-slot=trace]')).toBeNull()
})

it('opens the confirmed event through the existing evidence reader and restores keyboard focus on return', async () => {
  const snap = taskProgressFixture(req(), 'done')
  snap.entries[0].evidence = [{ action_id: 'paper-proof', event_id: 43 }]
  vi.spyOn(api, 'taskProgress').mockResolvedValue(snap)
  const reader = vi.spyOn(api, 'detachedActionTiming').mockResolvedValue(null)
  await show(1)
  const button = Array.from(div.querySelectorAll('button')).find((b) => b.textContent?.includes('#43'))!
  await act(async () => {
    button.focus()
    button.click()
  })
  expect(reader).toHaveBeenCalledWith(43)
  expect(useUiStore.getState().runtimeView).toBe(true)
  button.blur()
  await act(async () => useUiStore.getState().showConversation())
  expect(document.activeElement).toBe(button)
})
it('keeps a historical current step when its agent is sleeping in a later activation', async () => {
  const snap = taskProgressFixture(req(), 'history')
  const currentTeam = useUiStore.getState().team
  useUiStore.setState({ team: [{ ...currentTeam[0], id: scope.agent, role: 'printer', status: 'sleeping' }] })
  try {
    vi.spyOn(api, 'taskProgress').mockResolvedValue(snap)
    await show(1, false)
    const trigger = div.querySelector<HTMLButtonElement>('[data-slot=trace-collapsible-trigger]')!
    await act(async () => trigger.click())
    expect(div.textContent).toContain('Current step')
    expect(div.textContent).not.toContain('Task paused')
  } finally {
    useUiStore.setState({ team: currentTeam })
  }
})
it('places a parent plan only on its own segment when a child with the same agent is the only paged row', () => {
  const parent = {
    start_id: 3,
    end_id: 35,
    agent_id: 'a0',
    task_root_id: 3,
    started_at: '',
    ended_at: '',
    failed: false,
    tool_call_count: 1,
  }
  const child = { ...parent, start_id: 15, end_id: 25, task_root_id: undefined }
  expect(planAnchors([parent, child], [{ id: 17, agent: 'a0', turn: 15 }]).size).toBe(0)
  expect(planAnchors([parent, child], [{ id: 17, agent: 'a0', turn: 3 }]).get(17)?.root).toBe(3)
})

it('anchors an open parent to its off-page call on a single result page while the child is open', () => {
  const item = (id: number, kind: 'tool_result' | 'tool_called'): TimelineItem => ({
    indexed_turn_id: 3, message:null,
    event:{id, project_id:'p1', agent_id:'a0', stage_run_id:null, created_at:'', kind,
      payload:{ action_id:'printed-sheet', tool:'tasks', input:{action:'list'} }},
  })
  const parent = {start_id:3, end_id:null, task_root_id:3, agent_id:'a0', started_at:'', ended_at:null, failed:false,tool_call_count:1}
  const child = {...parent,start_id:15,task_root_id:undefined}
  const turns = [child,parent]
  const rows = buildRows([item(24,'tool_result')], 'all', {
    turn_windows:turns, chapter_base:0, boundary_pairs:[item(20,'tool_called')],
  })
  expect(rows.map(row=>row.idx)).toEqual([20])
  expect(timelinePlanAnchors(turns, rows).get(20)).toEqual({root:3,agent:'a0',active:true,turn:3})
})
