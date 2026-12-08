import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { ExecutionEvidence, evidenceTime } from './ExecutionEvidence'
import { api } from '../api'
import { ObservedActionTiming } from './ActionTiming'
import { DetachedAttempts } from './RequestAttempts'
import { useUiStore } from '../store'
import i18n from '../i18n'
import type { EvidencePage } from '../gen/EvidencePage'
import type { EvidenceDetail } from '../gen/EvidenceDetail'
import type { EvidenceNode } from '../gen/EvidenceNode'
;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true
const at = '2026-12-02 10:00:00'
const node = (id: number, kind: string): EvidenceNode => ({
  id,
  turn: 1,
  kind,
  at,
  action: null,
  tool: null,
  status: null,
  gap: null,
})
const page: EvidencePage = {
  action_timings: {},
  root: 1,
  water: 4,
  earlier: false,
  started_at: at,
  boundary: [],
  partial: null,
  next: null,
  nodes: [node(1, 'root'), node(2, 'request_envelope'), node(3, 'turn_failed')],
  edges: [
    { from: 1, to: 2, relation: 'turn', source: 'turn_id', from_at: at },
    { from: 1, to: 3, relation: 'turn', source: 'turn_id', from_at: at },
  ],
}
const detail = (event: number): EvidenceDetail => ({
  action_timings: [],
  event,
  action: null,
  fields: [{ name: 'code', value: 'proof-' + event }],
  current_state: null,
  ledger_state: null,
  known_cost_mc: null,
  read_at: at,
  question: null,
  queued: null,
  gap: null,
  truncated: false,
  child_dispatch: [],
  related_events: [],
  outside_water: false,
  can_locate: true,
  screenshot_path: null,
})
let el: HTMLDivElement
let app: ReturnType<typeof createRoot>
let epoch: number
const render = (active: boolean) =>
  act(async () => app.render(<ExecutionEvidence event={1} water={4} initial={1} active={active} />))
beforeEach(async () => {
  await i18n.changeLanguage('en')
  epoch = useUiStore.getState().projectEpoch
  el = document.createElement('div')
  document.body.appendChild(el)
  app = createRoot(el)
  vi.spyOn(api, 'executionGraph').mockResolvedValue(page)
  vi.spyOn(api, 'executionNode').mockImplementation(async (_, id) => detail(id))
  vi.spyOn(api, 'diagnosticRecords').mockResolvedValue({
    state: 'empty',
    records: [],
    truncated: false,
    dropped_lines: 0,
    unknown_count: 0,
  })
})
afterEach(async () => {
  await act(async () => app.unmount())
  el.remove()
  useUiStore.setState({ projectEpoch: epoch })
  vi.restoreAllMocks()
})
it('keeps graph/list selection and exposes both evidence identities with keyboard navigation', async () => {
  await render(true)
  expect(el.querySelector('svg path')).not.toBeNull()
  const root = el.querySelector<HTMLButtonElement>('[data-node="1"]')!
  await act(async () => root.dispatchEvent(new KeyboardEvent('keydown', { key: 'End', bubbles: true })))
  expect(el.querySelector('aside')?.textContent).toContain('proof-3')
  await act(async () => [...el.querySelectorAll('button')].find((b) => b.textContent === 'List')!.click())
  expect(el.querySelector('[data-node="3"]')?.getAttribute('aria-pressed')).toBe('true')
  expect(el.querySelector('aside')?.textContent).toContain('proof-3')
  expect(el.textContent).toContain('turn_id')
})
it.each(['project', 'hidden'])('ignores delayed node evidence after %s changes independently', async (cause) => {
  let release!: (v: EvidenceDetail) => void
  vi.mocked(api.executionNode).mockReturnValue(
    new Promise((resolve) => {
      release = resolve
    }),
  )
  await render(true)
  if (cause === 'hidden') await render(false)
  await act(async () => {
    if (cause === 'project') useUiStore.setState({ projectEpoch: epoch + 1 })
    release(detail(1))
  })
  expect(el.textContent).not.toContain('proof-1')
  expect(api.diagnosticRecords).not.toHaveBeenCalled()
})
it('preserves stable positions and selection when polling facts announce newer events', async () => {
  await render(true)
  const button = el.querySelector<HTMLButtonElement>('[data-node="2"]')!
  await act(async () => button.click())
  const pos = button.style.cssText
  vi.mocked(api.executionGraph).mockResolvedValue({
    ...page,
    nodes: [page.nodes[2], node(4, 'turn_finished')],
    water: 5,
  })
  await act(async () =>
    [...el.querySelectorAll('button')].find((b) => b.textContent === i18n.t('usage.refresh'))!.click(),
  )
  expect(el.querySelector('[data-node="2"]')).toBe(button)
  expect(button.style.cssText).toEqual(pos)
  expect(button.getAttribute('aria-pressed')).toBe('true')
  expect(el.querySelector('[data-node="4"]')).not.toBeNull()
})
it('renders unmeasured, same-second, discovery and backwards clocks without invented durations', () => {
  const end = node(3, 'turn_failed'),
    edges = [page.edges[1]]
  expect(evidenceTime(end, [], at).quality).toBe('point')
  expect(evidenceTime(end, edges, at).quality).toBe('sameSecond')
  expect(evidenceTime({ ...end, gap: 'discovery', at: '2026-12-03 10:00:00' }, edges, at)).toEqual({
    quality: 'discovery',
    start: 86400,
    end: 86400,
  })
  expect(evidenceTime({ ...end, at: '2026-12-02 09:00:00' }, edges, at).quality).toBe('clock')
})

it('opens a refreshed waterfall node with its own watermark', async () => {
  const onOpen = vi.fn()
  await act(async () =>
    app.render(<ExecutionEvidence event={1} water={4} initial={1} active waterfall onOpen={onOpen} />),
  )
  vi.mocked(api.executionGraph).mockResolvedValue({
    ...page,
    nodes: [page.nodes[2], node(5, 'turn_finished')],
    water: 5,
  })
  await act(async () =>
    [...el.querySelectorAll('button')].find((b) => b.textContent === i18n.t('usage.refresh'))!.click(),
  )
  await act(async () => el.querySelector<HTMLButtonElement>('[data-node="5"]')!.click())
  expect(onOpen).toHaveBeenCalledWith(5, 5)
})
it('draws a cross-segment resume and follows its outgoing proof with one node tab stop', async () => {
  vi.mocked(api.executionGraph).mockResolvedValue({
    ...page,
    nodes: [page.nodes[0], { ...page.nodes[1], turn: 2, kind: 'resume' }],
    edges: [{ ...page.edges[0], relation: 'resume', source: 'resume_from_turn_id' }],
  })
  await render(true)
  expect(el.querySelectorAll('svg path')).toHaveLength(1)
  expect(el.querySelectorAll('[data-node][tabindex="0"]')).toHaveLength(1)
  const edge = [...el.querySelectorAll('p button')].find((b) => b.textContent === '#2') as HTMLButtonElement
  await act(async () => edge.click())
  expect(document.activeElement?.getAttribute('data-node')).toBe('2')
  await act(async () =>
    document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true })),
  )
  expect(document.activeElement?.getAttribute('data-segment')).toBe('2')
  await act(async () =>
    document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })),
  )
  expect(document.activeElement?.getAttribute('data-node')).toBe('2')
})

it('expands historical sends and keeps partial prices and absent supplier models distinct', async () => {
  const first = {
    turn_id:null,root_turn_id:null,timing:null, following_wait:null, live_elapsed_ms:null,
    request: 'request7',
    state: 'failed',
    purpose: 'turn',
    slot: 'chat',
    configured_model: 'config-only',
    observed_model: null,
    error_code: 'transport',
    http_status: null,
    origin_kind: 'request_envelope',
    origin_ref: null,
    origin_event: 2,
    input_tokens: 1000,
    output_tokens: null,
    booked_mc: 100,
    cost_known: false,
    input_per_1k_mc: 100,
    output_per_1k_mc: 50,
  }
  vi.spyOn(api, 'requestAttempts').mockResolvedValue({
    attempts: [
      first,
      { ...first, request: 'request8', state: 'not_sent', booked_mc: 0, cost_known: true },
      { ...first, request: 'request9', state: 'outcome_unknown', booked_mc: 0 },
      {
        ...first,
        request: 'request10',
        state: 'succeeded',
        observed_model: 'model-from-response',
        output_tokens: 0,
        cost_known: true,
      },
    ],
    next: null,
    missing_image_events: [],
    read_at: at,
  })
  await render(true)
  await act(async () => el.querySelector<HTMLButtonElement>('[data-node="2"]')!.click())
  const attemptNodes = el.querySelectorAll<HTMLButtonElement>('[data-attempt-node]')
  expect(attemptNodes).toHaveLength(4)
  await act(async () => attemptNodes[2].click())
  expect(attemptNodes[2].getAttribute('aria-pressed')).toBe('true')
  await act(async () => [...el.querySelectorAll('button')].find((b) => b.textContent === 'List')!.click())
  expect(el.querySelector('[data-attempt-node="request9"]')?.getAttribute('aria-pressed')).toBe('true')
  const rows = Array.from(el.querySelectorAll('li details'))
  expect(rows).toHaveLength(4)
  expect(rows[0].querySelector('summary')?.textContent).toContain('0.001')
  expect(rows[0].querySelector('summary')?.textContent).toContain('Unknown cost')
  expect(rows[1].textContent).toContain('Not sent')
  expect(rows[2].textContent).toContain('Outcome unknown')
  expect(rows[3].textContent).toContain('model-from-response')
  expect(
    [...rows[0].querySelectorAll('dt')].find((el) => el.textContent === 'Provider-reported model')?.nextElementSibling
      ?.textContent,
  ).toBe('Unknown')
})

it('follows a dispatch to a child outside the loaded page and back to its own call in list mode', async () => {
  const call = { ...node(1, 'tool_called'), action: 'action7', tool: 'subagent' }
  const child = { ...node(3, 'child'), turn: 3 }
  vi.mocked(api.executionGraph).mockImplementation(async ({event}) => ({
    ...page, nodes: [event === 3 ? child : call],
    edges: event === 3 ? [{ from: 1, to: 3, relation: 'spawn', source: 'action7 · task-2', from_at: at }] : [],
    boundary: event === 3 ? [1] : [],
  }))
  vi.mocked(api.executionNode).mockImplementation(async (_, event) => ({
    ...detail(event), child_dispatch: [{event:3, task:'task-2', state:'started'}], related_events: event === 3 ? [1] : [],
  }))
  await render(true)
  const button = (s:string) => [...el.querySelectorAll<HTMLButtonElement>('aside button')].find(b => b.textContent === s)!
  await act(async () => button('task-2 · Child turn started #3').click())
  expect(api.executionGraph).toHaveBeenLastCalledWith({event:3,water:4,cursor:null,limit:null})
  await act(async () => [...el.querySelectorAll('button')].find(b=>b.textContent === 'List')!.click())
  expect(el.querySelector('[data-node="3"]')?.getAttribute('aria-pressed')).toBe('true')
  await act(async () => button('#1').click())
  expect(el.querySelector('[data-node="1"]')?.getAttribute('aria-pressed')).toBe('true')
})

it('refreshes a dispatch at its own event when a later receipt falls beyond the watermark', async () => {
  vi.mocked(api.executionGraph).mockResolvedValue({
    ...page, nodes: [{...node(1,'tool_called'),tool:'subagent'}],
  })
  vi.mocked(api.executionNode).mockResolvedValue({...detail(1),outside_water:true})
  await render(true)
  await act(async () => [...el.querySelectorAll<HTMLButtonElement>('aside button')].find(b=>b.textContent===i18n.t('usage.refresh'))!.click())
  expect(api.executionGraph).toHaveBeenLastCalledWith({event:1,water:null,cursor:null,limit:null})
})

it('polls host-confirmed samples only in the visible foreground and keeps rollback duration monotonic', async () => {
  vi.useFakeTimers()
  try {
    const focus=vi.spyOn(document,'hasFocus').mockReturnValue(true)
    const media = window.matchMedia('(prefers-reduced-motion: reduce)')
    vi.spyOn(window,'matchMedia').mockReturnValue(media)
    let reduced=false
    Object.defineProperty(media,'matches',{configurable:true,get:()=>reduced})
    const start=Date.parse('2026-12-02T10:00:01Z')
    const live = {root_turn_id:1,turn_id:1,request:'request1',state:'pending',purpose:'turn',slot:null,configured_model:null,observed_model:null,error_code:null,http_status:null,origin_kind:'request_envelope',origin_ref:null,origin_event:2,input_tokens:null,output_tokens:null,booked_mc:0,cost_known:false,input_per_1k_mc:null,output_per_1k_mc:null,following_wait:null,live_elapsed_ms:123,timing:{source:'transport' as const,started_ms:start,ended_ms:null,elapsed_ms:null,end_state:null,output:'thinking' as const,first_ms:17}}
    const receipt=vi.spyOn(api,'requestAttempts').mockImplementation(async()=>({attempts:[structuredClone(live)],read_at:at,next:null,missing_image_events:[]}))
    await act(async()=>app.render(<ExecutionEvidence event={1} water={4} initial={1} waterfall active/>))
    expect(el.querySelector('[data-request-timing]')?.textContent).toContain('123 ms')
    const reads=receipt.mock.calls.length
    focus.mockReturnValue(false)
    await act(async()=>{window.dispatchEvent(new Event('blur')); vi.advanceTimersByTime(5000)})
    expect(receipt).toHaveBeenCalledTimes(reads)
    focus.mockReturnValue(true)
    await act(async()=>window.dispatchEvent(new Event('focus')))
    expect(receipt.mock.calls.length).toBeGreaterThan(reads)
    reduced=true
    // Reduced motion freezes the displayed sample but must still notice a return.
    live.live_elapsed_ms=199
    await act(async()=>{media.dispatchEvent(new Event('change'));vi.advanceTimersByTime(4000)})
    expect(el.querySelector('[data-request-timing]')?.textContent).toContain('123 ms')
    receipt.mockResolvedValue({attempts:[{...live,state:'interrupted',live_elapsed_ms:null,timing:{...live.timing,end_state:'interrupted',ended_ms:start-500,elapsed_ms:246}}],read_at:at,next:null,missing_image_events:[]})
    await act(async()=>vi.advanceTimersByTime(3000))
    expect(el.querySelector('[data-request-timing]')?.textContent).toContain('246 ms')
    expect(el.querySelector('[data-request-timing]')?.textContent).toContain(i18n.t('executionEvidence.clock'))
    const ended=receipt.mock.calls.length
    await act(async()=>vi.advanceTimersByTime(10000))
    expect(receipt).toHaveBeenCalledTimes(ended)
  } finally {vi.useRealTimers()}
})

it('marks a wall-clock rollback between a completed wait and its confirmed successor', async () => {
  const start=Date.parse('2026-12-02T10:00:01Z')
  vi.spyOn(api,'requestAttempts').mockResolvedValue({attempts:[{
    root_turn_id:1,turn_id:1,request:'request1',state:'failed',purpose:'turn',slot:null,configured_model:null,observed_model:null,error_code:null,http_status:null,origin_kind:'request_envelope',origin_ref:null,origin_event:2,input_tokens:null,output_tokens:null,booked_mc:0,cost_known:false,input_per_1k_mc:null,output_per_1k_mc:null,live_elapsed_ms:null,
    timing:{source:'transport',started_ms:start,ended_ms:start+30,elapsed_ms:30,end_state:'failed',output:'no_output',first_ms:null},
    following_wait:{kind:'network',reason:'probe',after_request:'request1',before_request:'request2',started_ms:start+40,ended_ms:start+90,elapsed_ms:50,live_elapsed_ms:null,next_started_ms:start-70},
  }],read_at:at,next:null,missing_image_events:[]})
  await act(async()=>app.render(<ExecutionEvidence event={1} water={4} initial={1} waterfall active/>))
  expect(el.querySelector('[data-request-wait]')?.textContent).toContain(i18n.t('executionEvidence.clock'))
  expect(el.querySelector('[data-request-wait]')?.textContent).toContain('50 ms')
})

it.each([false, true])('follows an image until booking with missing receipts expanded = %s', async (expanded) => {
  vi.useFakeTimers()
  try {
    vi.spyOn(document, 'hasFocus').mockReturnValue(true)
    const row = {
      request: 'request-image', purpose: 'artist_image', state: 'pending', origin_kind: 'artist_image_request',
      origin_event: 99, turn_id: null, root_turn_id: null, origin_ref: 'ap1', slot: 'image',
      configured_model: null, observed_model: null, error_code: null, http_status: null,
      input_tokens: null, output_tokens: null, booked_mc: 0, cost_known: false,
      input_per_1k_mc: null, output_per_1k_mc: null, following_wait: null, live_elapsed_ms: null, timing: null,
    }
    let booked = false
    vi.spyOn(api, 'requestAttempts').mockImplementation(async ({scope}) => {
      const gaps = scope.kind === 'image_gaps'
      const attempts = booked ? (gaps ? [] : [{...row, state: 'failed', http_status: 503}]) : (gaps ? [row] : [])
      return { attempts, read_at: at, next: null, missing_image_events: !booked && gaps ? [99] : [], awaiting_image_receipt: !booked && !gaps ? true : undefined }
    })
    await act(async () => app.render(<DetachedAttempts active />))
    const open = async (d: HTMLDetailsElement) => act(async () => {
      d.open = true
      d.dispatchEvent(new Event('toggle'))
    })
    await open(el.querySelector('details')!)
    if (expanded) await open(el.querySelector('details details')!)
    const receipt = () => el.querySelector('details[data-receipt="request-image"]')
    if (expanded) expect(receipt()?.closest('details details details')).not.toBeNull()
    else expect(receipt()).toBeNull()
    booked = true
    await act(async () => vi.advanceTimersByTime(3000))
    expect(receipt()?.textContent).toContain('503')
    expect(el.querySelectorAll('[data-receipt="request-image"]')).toHaveLength(1)
  } finally {vi.useRealTimers()}
})

it('shows independent action phases, keeps open execution out of rankings and preserves a legacy approval edge',async()=>{
  const zero=Date.parse('2026-12-02T10:00:00Z')
  const first={...node(2,'tool_called'),action:'a',tool:'counter'}
  const second={...node(3,'tool_called'),action:'b',tool:'counter'}
  const decision={...node(4,'permission_allowed'),at:'2026-12-02 10:00:10',action:'a'}
  const span=(event:number,phase:'execution'|'queue'|'settlement',start:number,end:number|null)=>({
    event,phase,started_ms:zero+start,ended_ms:end==null?null:zero+end,elapsed_ms:end==null?null:end-start,live:false,
  })
  vi.mocked(api.executionGraph).mockResolvedValue({...page,nodes:[page.nodes[0],first,second,decision],edges:[{from:2,to:4,relation:'approval_wait',source:'q1',from_at:at}],
    action_timings:{a:[span(5,'queue',10000,10003),span(6,'execution',10003,10011),span(7,'settlement',10011,10017)],b:[span(8,'execution',10002,null)]}})
  await act(async()=>app.render(<ExecutionEvidence event={1} initial={2} water={4} active waterfall/>))
  expect(el.textContent).toContain('Approval wait ≈ 10 s')
  expect(el.textContent).toContain('Tool execution · 8 ms')
  expect(el.textContent).toContain(i18n.t('timing.endUnknown'))
  expect(el.textContent).not.toContain(i18n.t('actionTiming.slowest'))
  expect(el.querySelectorAll('[data-action-phase="execution"]')).toHaveLength(2)
})

it('polls only the visible action and accepts a return only from its original turn', async () => {
  vi.useFakeTimers()
  try {
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true)
    const open = {event: 4, phase: 'execution' as const, started_ms: 100, ended_ms: null, elapsed_ms: null, live: true, live_elapsed_ms: 5}
    const done = {...open, ended_ms: 147, elapsed_ms: 47, live: false}
    const sameCall = {...node(2,'tool_called'), action:'act', tool:'counter'}
    const read = vi.mocked(api.executionGraph)
    read.mockResolvedValue({...page, water:8, nodes:[{...sameCall, turn:9}], action_timings:{act:[done]}})
    await act(async()=>app.render(<ObservedActionTiming root={1} turn={1} action="act" event={2} water={4} spans={[open]} active/>))
    await act(async()=>vi.advanceTimersByTime(3000))
    expect(read).toHaveBeenCalledWith({event:2,water:null,cursor:null,limit:1})
    expect(el.textContent).toContain('5 ms')
    expect(el.textContent).not.toContain('47 ms')
    focus.mockReturnValue(false)
    const count = read.mock.calls.length
    await act(async()=>{window.dispatchEvent(new Event('blur'));vi.advanceTimersByTime(5000)})
    expect(read).toHaveBeenCalledTimes(count)
    read.mockResolvedValue({...page, water:8, nodes:[sameCall], action_timings:{act:[done]}})
    focus.mockReturnValue(true)
    await act(async()=>window.dispatchEvent(new Event('focus')))
    expect(el.textContent).toContain('47 ms')
    await act(async()=>vi.advanceTimersByTime(5000))
    expect(read).toHaveBeenCalledTimes(count+1)
  } finally {vi.useRealTimers()}
})

it('refreshes an open detached event through its own action after execution settles', async () => {
  vi.useFakeTimers()
  try {
    vi.spyOn(document,'hasFocus').mockReturnValue(true)
    const execution={event:10,phase:'execution' as const,started_ms:220,ended_ms:null,elapsed_ms:null,live:true}
    const settlement={...execution,event:11,phase:'settlement' as const,started_ms:239,live:true}
    const measured={...execution,ended_ms:239,elapsed_ms:19,live:false}
    const read=vi.spyOn(api,'detachedActionTiming')
      .mockResolvedValueOnce({action:'direct',state:'succeeded',truncated:false,intervals:[measured,settlement]})
      .mockResolvedValue({action:'direct',state:'succeeded',truncated:false,intervals:[measured,{...settlement,ended_ms:241,elapsed_ms:2,live:false}]})
    await act(async()=>app.render(<ObservedActionTiming root={null} turn={null} event={8} action="direct" water={0}
      spans={[execution]} active detachedState="executing"/>))
    await act(async()=>vi.advanceTimersByTime(3000))
    expect(read).toHaveBeenCalledWith(8)
    expect(el.textContent).toContain('19 ms')
    expect(el.textContent).toContain(i18n.t('timing.inFlight'))
    await act(async()=>vi.advanceTimersByTime(3000))
    expect(el.textContent).toContain('2 ms')
    expect(el.textContent).not.toContain(i18n.t('timing.inFlight'))
    expect(api.executionGraph).not.toHaveBeenCalled()
    await act(async()=>vi.advanceTimersByTime(6000))
    expect(read).toHaveBeenCalledTimes(2)
  } finally {vi.useRealTimers()}
})
