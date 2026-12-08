import { Fragment, useCallback, useEffect, useRef, useState } from 'react'
import { AgentCapabilitiesPanel } from './AgentCapabilitiesPanel'
import { bindingFor, formatBinding } from '../keymap'
import { DetachedAttempts } from './RequestAttempts'
import { ExecutionEvidence } from './ExecutionEvidence'
import { useTranslation } from 'react-i18next'
import { api, errText } from '../api'
import { useUiStore } from '../store'
import { fmtTime, fmtYuan } from '../usage'
import type { ExecutionCursor } from '../gen/ExecutionCursor'
import type { ExecutionFilter } from '../gen/ExecutionFilter'
import type { ExecutionListPage } from '../gen/ExecutionListPage'
import { Icon } from './Icon'
import { FullWidthStatus } from './shell/CanvasTabs'
import { SwitchWaitBanner } from './SwitchWaitBanner'
import { Button } from './ui/button'
import { Empty } from './ui/empty'
import { Field, Input } from './ui/input'
import { NativeSelect } from './ui/native-select'
import { InlineError } from './ui/inline-error'
import { SkeletonRows } from './ui/skeleton'

const empty: ExecutionFilter = { agent: null, stage: null, status: null, from: null, until: null, search: null }
const statuses = ['unknown', 'ended', 'waiting', 'stopped', 'failed'] as const

export function RuntimeOverview({ visible, active, ready }: { visible: boolean; active: boolean; ready: boolean }) {
  const { t } = useTranslation()
  const [visited, setVisited] = useState(false)
  const page = useUiStore(s => s.runtimePage)
  const back = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    if (active) { setVisited(true); back.current?.focus() }
  }, [active])
  const project = useUiStore(s => s.projectName)
  if (!visible && !visited) return null
  return <section data-runtime-overview hidden={!visible} aria-label={t('runtime.title')}
    className="flex min-h-0 min-w-0 flex-1 flex-col">
    <header data-tauri-drag-region className="flex h-12 flex-none items-center gap-2 border-b border-line-soft px-4">
      <Button ref={back} variant="ghost" size="xs" onClick={() => {
        useUiStore.getState().showConversation()
        requestAnimationFrame(() => document.querySelector<HTMLElement>('[data-nav="runtime"], [data-rail="runtime"] button')?.focus())
      }}><Icon name="arrow-left" size={14} />{t('canvas.backToChat')}</Button>
      <h1 className="min-w-0 flex-1 truncate text-[13px] font-semibold">{t('runtime.title')} <span className="font-normal text-ink-3">{project}</span></h1>
      {active && <FullWidthStatus />}
    </header>
    {visible && <SwitchWaitBanner />}
    <nav aria-label={t('runtime.title')} className="flex flex-wrap gap-1 border-b border-line-soft px-4 py-2">
      <Button size="sm" variant={page === 'runs' ? 'default' : 'ghost'} aria-pressed={page === 'runs'}
        title={[t('capability.runs'), formatBinding(bindingFor('runtimeOverview'))].filter(Boolean).join(' · ')}
        onClick={() => useUiStore.getState().openRuntimeOverview()}>{t('capability.runs')}</Button>
      <Button size="sm" variant={page === 'capabilities' ? 'default' : 'ghost'} aria-pressed={page === 'capabilities'}
        title={[t('capability.title'), formatBinding(bindingFor('agentCapabilities'))].filter(Boolean).join(' · ')}
        onClick={() => useUiStore.getState().openAgentCapabilities()}>{t('capability.title')}</Button>
    </nav>
    {ready ? <>
      <div hidden={page !== 'runs'} className={page === 'runs' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
        <ExecutionResults active={active && page === 'runs'} />
      </div>
      {page === 'capabilities' && <AgentCapabilitiesPanel active={active} />}
    </> : <div role="status" aria-label={t('app.loading')}><SkeletonRows /></div>}
  </section>
}

function ExecutionResults({ active }: { active: boolean }) {
  const { t } = useTranslation()
  const [filter, setFilter] = useState<ExecutionFilter>(empty)
  const [page, setPage] = useState<ExecutionListPage | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [retry, setRetry] = useState<'refresh' | 'more'>('refresh')
  const [built, setBuilt] = useState(false)
  const [advanced, setAdvanced] = useState(0)
  const sequence = useRef(0)
  const [expanded,setExpanded]=useState<number|null>(null)
  const [detail,setDetail]=useState<{event:number;water:number|null;selected:number;visit?:number}|null>(null)
  const [selection,setSelection]=useState<{id:number;water:number}|null>(null)
  const visit=useRef(0)
  const target=useUiStore(s=>s.runtimeEvidenceTarget)
  useEffect(()=>{
    if (target && target.epoch===useUiStore.getState().projectEpoch) {
      setDetail({event:target.event,water:null,selected:target.event,visit:++visit.current})
      useUiStore.setState({runtimeEvidenceTarget:null})
    }
  },[target])
  const rowFocus=useRef<HTMLButtonElement|null>(null)
  const backToRows=()=>{
    setDetail(null)
    requestAnimationFrame(()=>rowFocus.current?.isConnected ? rowFocus.current.focus() : document.querySelector<HTMLElement>('[data-runtime-results] input')?.focus())
  }
  const team = useUiStore(s => s.team)
  const stages = useUiStore(s => s.stages)
  const latest = useUiStore(s => s.timelineFacts?.latest_event_id ?? 0)
  const load = useCallback(async (cursor: ExecutionCursor | null = null) => {
    const seq = ++sequence.current
    const epoch = useUiStore.getState().projectEpoch
    const current = () => seq === sequence.current && epoch === useUiStore.getState().projectEpoch
    setLoading(true)
    setError('')
    try {
      const next = await api.executionList({ filter, cursor, limit: null })
      if (current()) setPage(prior => cursor && prior ? { ...next, latest_event: prior.latest_event, rows: [...prior.rows, ...next.rows] } : next)
    } catch (e) {
      if (current()) { setError(errText(e)); setRetry(cursor ? 'more' : 'refresh') }
    } finally {
      if (current()) setLoading(false)
    }
  }, [filter])
  useEffect(() => {
    void load()
    return () => { sequence.current++ }
  }, [load])
  const indexing = page?.indexing === true
  const noRows = page?.rows.length === 0
  useEffect(() => {
    if (!active || !indexing || built || error) return
    let cancelled = false
    const epoch = useUiStore.getState().projectEpoch
    const current = () => !cancelled && useUiStore.getState().projectEpoch === epoch
    const advance = async () => {
      try {
        while (current()) {
          const count = await api.advanceExecutionIndex()
          if (!current()) return
          setAdvanced(n => n + count)
          if (count < 64) {
            setBuilt(true)
            if (noRows) void load()
            return
          }
          await new Promise(resolve => setTimeout(resolve, 20))
        }
      } catch (e) {
        if (current()) { setError(errText(e)); setRetry('refresh') }
      }
    }
    void advance()
    return () => { cancelled = true }
  }, [active, indexing, noRows, built, error, load])
  const change = (next: ExecutionFilter) => {
    sequence.current++
    setPage(null)
    setError('')
    setLoading(true)
    setFilter(next)
  }
  const select = (key: 'agent' | 'stage' | 'status', options: [string, string][]) =>
    <NativeSelect aria-label={t('runtime.' + key)} className="w-auto min-w-0" value={filter[key] ?? ''}
      onChange={e => change({ ...filter, [key]: e.target.value || null })}>
      <option value="">{t('runtime.' + key)}</option>
      {options.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
    </NativeSelect>
  const filtered = Object.values(filter).some(Boolean)
  return <>{detail && <div className="@container min-h-0 flex-1 overflow-y-auto px-5 py-4 text-[13px]">
    <Button size="sm" onClick={backToRows} autoFocus>{t('executionEvidence.overview')}</Button>
    <ExecutionEvidence key={detail.event+"-"+(detail.visit??0)} onBack={backToRows} event={detail.event} water={detail.water} initial={detail.selected} active={active}/>
  </div>}
  <div hidden={!!detail} data-runtime-results aria-busy={loading} className="@container min-h-0 flex-1 overflow-y-auto px-5 py-4 text-[13px] text-ink">
    <div className="mx-auto flex max-w-[1080px] flex-col gap-3">
      <div className="flex flex-wrap items-end gap-2">
        <Input aria-label={t('runtime.search')} placeholder={t('runtime.search')} leading={<Icon name="search" />} className="min-w-0 flex-auto basis-60"
          value={filter.search ?? ''} onChange={e => change({ ...filter, search: e.target.value || null })} />
        {select('stage', stages.map(s => [s.run_id, s.stage]))}
        {select('agent', team.map(a => [a.id, a.role]))}
        {select('status', statuses.map(s => [s, t('runtime.' + s)]))}
        <Button size="sm" loading={loading} onClick={() => void load()}>{t('usage.refresh')}</Button>
      </div>
      <div className="flex flex-wrap items-end gap-2">
        {(['from', 'until'] as const).map(key => <Field key={key} htmlFor={'runtime-' + key} label={t('runtime.' + key)}>
          <Input id={'runtime-' + key} type="date" value={filter[key] ?? ''} onChange={e => change({ ...filter, [key]: e.target.value || null })} />
        </Field>)}
        {filtered && <Button variant="ghost" size="sm" onClick={() => change(empty)}>{t('runtime.clear')}</Button>}
      </div>
      {error && <InlineError title={t(page ? 'runtime.stale' : 'runtime.error')} desc={error} onRetry={() => void load(retry === 'more' ? page?.next_cursor : null)} retryLabel={t('usage.refresh')} />}
      {loading && !page && <div role="status" aria-label={t('app.loading')}><SkeletonRows /></div>}
      {page?.indexing && <div role="status">{t('runtime.indexing', { water: page.watermark, latest: page.latest_event })} · {t('runtime.progress', { count: advanced })} {built && <Button size="xs" onClick={() => void load()}>{t('usage.refresh')}</Button>}</div>}
      {page?.missing_spill && <p>{t('runtime.missing_spill')}</p>}
      {page && latest > page.latest_event && <Button size="sm" onClick={() => void load()}>{t('runtime.newRows')}</Button>}
      {page && page.rows.length === 0 && !page.indexing && !page.next_cursor && <Empty icon="clock" title={t(filtered ? 'settingsUi.noMatches' : 'runtime.empty')} />}
      {!!page?.rows.length && <table className="w-full table-fixed text-left">
        <thead className="text-[12px] text-ink-3"><tr>
          <th className="pb-2">{t('runtime.activation')}</th>
          <th className="w-1/4 pb-2">{t('runtime.status')}</th>
          <th className="w-1/4 pb-2">{t('runtime.cost')}</th>
        </tr></thead>
        <tbody>{page.rows.map(r => <Fragment key={r.root_turn_id}><tr className="border-t border-line-soft align-top">
          <td className="break-words py-3 pr-2"><Button size="xs" variant="ghost" aria-expanded={expanded===r.root_turn_id}
            aria-label={t('executionEvidence.waterfall')+' #'+r.root_turn_id} onClick={()=>{setExpanded(expanded===r.root_turn_id?null:r.root_turn_id);setSelection(null)}}>
            <Icon name={expanded===r.root_turn_id?'chevron-down':'chevron-right'} size={14}/></Button>
            <Button size="xs" onClick={e=>{rowFocus.current=e.currentTarget;setDetail({event:r.root_turn_id,water:expanded===r.root_turn_id && selection?selection.water:page.watermark,selected:expanded===r.root_turn_id && selection?selection.id:r.root_turn_id})}}>
              {r.agent ?? t('runtime.unknown')} #{r.root_turn_id}</Button>
            <div>{r.stage}</div><time className="text-ink-2 tabular-nums">{fmtTime(r.started_at)}</time>
            {(r.resumes > 0 || r.children > 0) && <div className="text-ink-3">{t('runtime.segments', { resumes: r.resumes, children: r.children })}</div>}
          </td>
          <td className="break-words py-3 pr-2" title={t('runtime.readAt', { time: fmtTime(r.state_read_at, true) })}>{t(r.status === 'waiting' && !r.question_queued ? 'runtime.waitRecorded' : 'runtime.' + r.status)}
            {r.question_id && <div className="font-mono text-ink-3">{r.question_id}</div>}
            {r.gap && <div className="text-ink-3">{t('runtime.' + r.gap)}</div>}
            {r.needs_review > 0 && <div>{t('runtime.review', { count: r.needs_review })}</div>}
          </td>
          <td className="break-words py-3 tabular-nums">{r.known_cost_mc === null ? t('runtime.unknown') : fmtYuan(r.known_cost_mc)}
            {r.unknown_costs > 0 && <div>{t('runtime.unknownCosts', { count: r.unknown_costs })}</div>}
          </td>
        </tr>{expanded===r.root_turn_id && <tr><td colSpan={3}>
          <ExecutionEvidence key={r.root_turn_id} event={r.root_turn_id} water={page.watermark} initial={selection?.id??r.root_turn_id}
            waterfall active={active && !detail} onBack={()=>{setExpanded(null);document.querySelector<HTMLElement>('[data-runtime-results] button[aria-expanded="true"]')?.focus()}} onOpen={(id,water)=>{setSelection({id,water});rowFocus.current=document.querySelector<HTMLButtonElement>('[data-runtime-results] [data-node="'+id+'"]');setDetail({event:r.root_turn_id,water,selected:id})}}/>
        </td></tr>}</Fragment>)}</tbody>
      </table>}
      {page && <p className="text-[12px] text-ink-3">{t('runtime.coverage', { count: page.rows.length, water: page.watermark, time: fmtTime(page.read_at, true) })}</p>}
      {page && <DetachedAttempts active={active && !detail} />}
      {page?.next_cursor && <Button size="sm" disabled={loading} onClick={() => void load(page.next_cursor)}>{t('runtime.more')}</Button>}
    </div>
  </div></>
}
