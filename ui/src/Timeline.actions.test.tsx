import { act, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import './i18n'
import { EventRow, Timeline } from './components/Timeline'
import { useUiStore } from './store'
import { api, type TimelineItem } from './api'

vi.mock('react-virtuoso', () => ({
  Virtuoso: ({ data, itemContent }: { data: unknown[]; itemContent: (i: number, row: unknown) => ReactNode }) =>
    <div>{data.map((row, i) => <div key={i}>{itemContent(i, row)}</div>)}</div>,
}))
;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

it('unknown result after permission/turn events settles the original timeline action', async () => {
  const event = (id: number, kind: TimelineItem['event']['kind'], payload: Record<string, unknown>): TimelineItem => ({
    event: { id, kind, payload, agent_id: 'a1', project_id: 'p1', stage_run_id: null, created_at: '' }, message: null,
  })
  useUiStore.setState({ timeline: [
    event(1, 'tool_called', { tool: 'bash', action_id: 'A', input: { cmd: 'write-file' } }),
    event(2, 'permission_asked', {}),
    event(3, 'turn_failed', {}),
    event(4, 'tool_result', { tool: 'bash', action_id: 'A', ok: null, state: 'unknown' }),
  ], pending: [], team: [], streams: {}, thinkings: {}, streamDone: {} })
  const el = document.createElement('div')
  const root = createRoot(el)
  await act(async () => root.render(<Timeline />))
  const group = Array.from(el.querySelectorAll('.sysrow')).find((row) => row.textContent?.includes('1 tool calls'))!
  expect(group).toBeTruthy()
  await act(async () => group.dispatchEvent(new MouseEvent('click', { bubbles: true })))
  expect(el.textContent).toContain('Tool outcome unknown')
  expect(el.querySelector('.exec-card .spinner-ring')).toBeNull()
  await act(async () => root.unmount())
})

it('return summary exposes unresolved outcomes and exception history without expanding the card', async () => {
  useUiStore.setState({ timeline: [{ event: {
    id: 20, kind: 'return_summary', project_id: 'p1', agent_id: null, stage_run_id: null, created_at: '',
    payload: { since_event: 1, deliveries: [], pending_todos: [{ kind: 'permission', count: 1 }],
      attention: { unresolved_actions: 2, unknown_cost_records: 3, budget_stops: 1, exception_decisions: 1, policy_candidates: 1 } },
  }, message: null }], pending: [], team: [], streams: {}, thinkings: {}, streamDone: {} })
  const el = document.createElement('div'); const root = createRoot(el)
  try {
    await act(async () => root.render(<Timeline />))
    expect(el.textContent).toContain('Unknown action outcomes: 2')
    expect(el.textContent).toContain('Cost not yet known: 3')
    expect(el.textContent).toContain('Budget/capacity stops while away: 1')
    expect(el.textContent).toContain('Exception decisions while away (not passes): 1')
    expect(el.textContent).toContain('Policy candidates: 1')
  } finally { await act(async () => root.unmount()) }
})

it('provider failure remains visible outside system-event folds without a click', async () => {
  // 2026-09-30 原生验收：HTTP400 被折成“9 条系统事件”，负责人看不到为何停住。
  useUiStore.setState({ timeline: [1, 2, 3, 4].map((id) => ({
    event: { id, kind: id === 4 ? 'turn_failed' : 'system', project_id: 'p1', agent_id: 'a1', stage_run_id: null, created_at: '',
      payload: id === 4 ? { outcome: 'refused: HTTP 400' } : { kind: 'request_envelope' } },
    message: null,
  })), pending: [], team: [], streams: {}, thinkings: {}, streamDone: {} })
  const el = document.createElement('div'); const root = createRoot(el)
  try {
    await act(async () => root.render(<Timeline />))
    expect(el.textContent).toContain('turn failed')
    expect(el.textContent).toContain('HTTP 400')
  } finally { await act(async () => root.unmount()) }
})

it('a saved permission exposes background continuation without claiming execution success', async () => {
  useUiStore.setState({ timeline: [1, 2, 3, 4].map(id => ({
    event: { id, kind: id === 2 ? 'permission_allowed' : 'system', project_id: 'p1', agent_id: 'a0', stage_run_id: null, created_at: '',
      payload: id === 2 ? { action_id: 'A', tool: 'bash', execution: 'queued' } : { kind: 'request_envelope' } }, message: null,
  })), pending: [], team: [], streams: {}, thinkings: {}, streamDone: {} })
  const el = document.createElement('div'); const root = createRoot(el)
  try {
    await act(async () => root.render(<Timeline />))
    expect(el.textContent).toContain('Decision saved · bash queued to continue')
    expect(el.textContent).not.toContain('bash completed')
  } finally { await act(async () => root.unmount()) }
})

it('exposes the actual execution start after a saved permission', async () => {
  useUiStore.setState({ timeline: [1, 2, 3, 4, 5].map(id => ({
    event: { id, kind: 'system', project_id: 'p1', agent_id: 'a0', stage_run_id: null, created_at: '',
      payload: id === 3 ? { kind: 'tool_execution_started', tool: 'bash', action_id: 'A' } : { kind: 'request_envelope' } }, message: null,
  })), pending: [], team: [], streams: {}, thinkings: {}, streamDone: {} })
  const el = document.createElement('div'); const root = createRoot(el)
  try {
    await act(async () => root.render(<Timeline />))
    expect(el.textContent).toContain('bash started executing')
  } finally { await act(async () => root.unmount()) }
})

it('shows browser observation screenshot evidence through the same local thumbnail control', async () => {
  // Extension12 integration: browser observations persist the same screenshot
  // envelope as native observations and must not disappear behind a tool prefix.
  useUiStore.setState({ timeline: [
    { event: { id: 101, kind: 'tool_called', project_id: 'p1', agent_id: 'a1', stage_run_id: null, created_at: '', payload: { tool: 'browser_observe', action_id: 'browser-image', input: { op: 'observe' } } }, message: null },
    { event: { id: 102, kind: 'tool_result', project_id: 'p1', agent_id: 'a1', stage_run_id: null, created_at: '2026-10-02T00:00:00Z', payload: { action_id: 'browser-image', ok: true, result: { output: { ok: true, result: { screenshot_path: '/project/.hexagon/computer-use/screenshots/test.png', title: 'Project browser' } } } } }, message: null },
  ], pending: [], team: [], streams: {}, thinkings: {}, streamDone: {} })
  const el = document.createElement('div'); const root = createRoot(el)
  try {
    await act(async () => root.render(<Timeline />))
    const group = Array.from(el.querySelectorAll('.sysrow')).find(row => row.textContent?.includes('1 tool calls'))!
    await act(async () => group.dispatchEvent(new MouseEvent('click', { bubbles: true })))
    await act(async () => el.querySelector<HTMLButtonElement>('.tchip-row')!.click())
    expect(el.querySelector('.desktop-screenshot-thumbnail')).not.toBeNull()
    expect(el.querySelector('figcaption')?.textContent).toContain('Project browser')
  } finally { await act(async () => root.unmount()) }
})

it('owner interruption displays a neutral stop while a provider failure remains an error', async () => {
  // Fullstack QA 2026-10-05: /pause appeared as a red failure with the Rust
  // debug string Ok(Interrupted), making an intentional stop look broken.
  useUiStore.setState({ timeline: [
    { event: { id: 201, kind: 'turn_failed', project_id: 'p1', agent_id: 'a1', stage_run_id: null, created_at: '', payload: { error: 'Ok(Interrupted)' } }, message: null },
    { event: { id: 202, kind: 'turn_failed', project_id: 'p1', agent_id: 'a1', stage_run_id: null, created_at: '', payload: { outcome: 'refused: HTTP 400' } }, message: null },
  ], pending: [], team: [], streams: {}, thinkings: {}, streamDone: {} })
  const el = document.createElement('div'); const root = createRoot(el)
  try {
    await act(async () => root.render(<Timeline />))
    const labels = Array.from(el.querySelectorAll<HTMLElement>('.syslabel'))
    // I04 adds the original-event link inside the status label. Check the
    // saved stop text and its link independently, retaining the neutral tone.
    const stopped = el.querySelector<HTMLElement>('[data-timeline-event="201"] .syslabel')
    expect(stopped?.firstChild?.textContent).toBe('turn stopped')
    expect(stopped?.querySelector('button')?.textContent).toMatch(/#201$/)
    expect(stopped!.style.color).toBe('')
    expect(el.textContent).not.toContain('Ok(Interrupted)')
    // ui-redesign 票 05（components C4「高风险系统行红字」）：旧 token --err 按 foundations §10 迁到 --red
    //（ADR 0088 换皮，语义不变：主动停止仍无色，提供方失败仍是红）。
    // owner-followups-1015 票 09：红字改吃文字档 --red-ink（基色 --red 在浅色卡面上只有 4.0:1），语义不变。
    expect(labels.find(label => label.textContent?.includes('HTTP 400'))?.style.color).toBe('var(--red-ink)')
  } finally { await act(async () => root.unmount()) }
})

it('opens a detached action at the original event and shows its measured execution', async () => {
  const lookup=vi.spyOn(api,'detachedActionTiming').mockResolvedValue({action:'direct',state:'succeeded',truncated:false,intervals:[
    {phase:'execution',event:313,started_ms:100,ended_ms:107,elapsed_ms:7,live:false},
  ]})
  useUiStore.setState({timeline:[{event:{id:310,kind:'tool_called',project_id:'p1',agent_id:'a1',stage_run_id:null,
    created_at:'2026-12-01 00:00:00',payload:{tool:'counter',action_id:'direct',input:{}}},message:null},
    {event:{id:314,kind:'tool_result',project_id:'p1',agent_id:'a1',stage_run_id:null,created_at:'2026-12-01 01:00:00',
    payload:{tool:'counter',action_id:'direct',ok:true,state:'succeeded',execution_ms:7,result:{output:'ok'}}},message:null}],
    pending:[],team:[],streams:{},thinkings:{},streamDone:{}})
  const el=document.createElement('div')
  const root=createRoot(el)
  try {
    await act(async()=>root.render(<Timeline/>))
    await act(async()=>el.querySelector<HTMLElement>('.sysrow')!.click())
    await act(async()=>el.querySelector<HTMLButtonElement>('.tchip-row')!.click())
    await act(async()=>Array.from(el.querySelectorAll('button')).find(b=>b.textContent?.endsWith('#310'))!.click())
    expect(lookup).toHaveBeenCalledWith(310)
    expect(el.querySelector('[data-action-phase="execution"]')?.textContent).toContain('7 ms')
    expect(el.textContent).not.toContain('3600')
  } finally {await act(async()=>root.unmount()); lookup.mockRestore()}
})

it.each(['release_confirmed','release_failed'] as const)('keeps %s preflight time on the original project event', async kind => {
  const rootEl=document.createElement('div')
  const root=createRoot(rootEl)
  const item: TimelineItem={event:{id:42,kind,project_id:'p1',agent_id:null,stage_run_id:null,
    created_at:'2026-12-01 00:00:00',payload:{duration_ms:235}},message:null}
  try {
    await act(async()=>root.render(<EventRow item={item}/>))
    expect(rootEl.textContent).toContain('Release including preflight · 235 ms')
    expect(rootEl.querySelector('button')).toBeNull()
  } finally {await act(async()=>root.unmount())}
})
