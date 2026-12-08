import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { api, errText } from '../api'
import { useUiStore } from '../store'
import { fmtTime, fmtYuan, parseTime } from '../usage'
import { EVIDENCE_TIMELINE_JUMP_EVENT } from '../timelineJump'
import { LOCATE_PENDING_EVENT } from '../managedNext'
import type { EvidencePage } from '../gen/EvidencePage'
import type { EvidenceQuery } from '../gen/EvidenceQuery'
import type { EvidenceNode } from '../gen/EvidenceNode'
import type { RequestAttempt } from '../gen/RequestAttempt'
import type { EvidenceEdge } from '../gen/EvidenceEdge'
import type { EvidenceDetail } from '../gen/EvidenceDetail'
import { TimingBar, TimingFacts, WaitFacts } from './RequestTiming'
import { ObservedActionTiming } from './ActionTiming'
import { SupportBundleExport } from './SupportBundleExport'
import { RequestAttempts } from './RequestAttempts'
import { Button } from './ui/button'
import { DesktopToolDetails } from './DesktopToolDetails'
import { Segmented, SegmentedItem } from './ui/toggle-group'
import { InlineError } from './ui/inline-error'

type Props = {
  event: number
  water: number | null
  initial: number
  active: boolean
  waterfall?: boolean
  onOpen?: (id: number, water: number) => void
  onBack?: () => void
}
type Load = { query: EvidenceQuery; append: boolean }

// Only a pair of saved boundaries defines elapsed time. In particular,
// discovering an interrupted turn on reopening never extends it overnight.
export function evidenceTime(n: EvidenceNode, edges: EvidenceEdge[], origin: string) {
  const end = parseTime(n.at)
  const zero = parseTime(origin)
  const start = edges.find(
    (e) =>
      e.relation === 'approval_wait' ||
      e.relation === 'execution' ||
      (e.relation === 'turn' && ['turn_finished', 'turn_failed'].includes(n.kind)) ||
      (e.relation === 'request' && n.kind === 'activation_observation'),
  )
  const begin = start ? parseTime(start.from_at) : end
  const startOffset = (begin - zero) / 1000
  const endOffset = (end - zero) / 1000
  if (n.gap === 'discovery') {
    const point = Number.isFinite(endOffset) ? Math.max(0, endOffset) : 0
    return { quality: 'discovery', start: point, end: point }
  }
  if (!Number.isFinite(startOffset) || !Number.isFinite(endOffset)) return { quality: 'point', start: 0, end: 0 }
  if (startOffset < 0 || endOffset < startOffset) return { quality: 'clock', start: 0, end: 0 }
  return {
    quality: start
      ? end === begin
        ? 'sameSecond'
        : start.relation === 'approval_wait'
          ? 'approval_wait'
          : start.relation === 'execution'
            ? 'execution'
            : 'rough'
      : 'point',
    start: startOffset,
    end: endOffset,
  }
}

function isDispatch(node: EvidenceNode) {
  return ['child', 'child_dispatch', 'child_dispatch_outcome'].includes(node.kind)
}

function nodeTone(node: EvidenceNode) {
  if (node.kind === 'permission_denied' || node.status === 'failed' || node.kind === 'model_request_failed')
    return 'text-red-ink'
  if (node.kind === 'permission_asked' || node.status === 'waiting') return 'text-orange-ink'
  return ''
}

function mergePage(old: EvidencePage | null, next: EvidencePage): EvidencePage {
  if (!old) return next
  const known = new Set(old.nodes.map((n) => n.id))
  const extra = next.nodes.filter((n) => !known.has(n.id))
  const added = new Set(extra.map((n) => n.id))
  const nodes = [...old.nodes, ...extra]
  const loaded = new Set(nodes.map((n) => n.id))
  return {
    ...next,
    action_timings: { ...old.action_timings, ...next.action_timings },
    partial_actions: [...new Set([...(old.partial_actions ?? []), ...(next.partial_actions ?? [])])],
    earlier: old.earlier,
    nodes,
    edges: [...old.edges, ...next.edges.filter((e) => added.has(e.to))],
    boundary: [...new Set([...old.boundary, ...next.boundary])].filter((id) => !loaded.has(id)),
  }
}

export function ExecutionEvidence({ event, water, initial, active, waterfall = false, onOpen, onBack }: Props) {
  const { t } = useTranslation()
  const [page, setPage] = useState<EvidencePage | null>(null)
  const [selection, setSelection] = useState(initial)
  const [picked, pick] = useState<string | null>(null)
  const select = (id: number) => {
    setSelection(id)
    pick(null)
  }
  const [branch, setBranch] = useState<{
    event: number
    version: number
    epoch: number
    rows: RequestAttempt[]
  } | null>(null)
  const epoch = useUiStore((s) => s.projectEpoch)
  const [mode, setMode] = useState('graph')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [version, setVersion] = useState(0)
  const acceptAttempts = useCallback(
    (rows: RequestAttempt[]) => {
      setBranch({ event: selection, version, epoch, rows })
    },
    [selection, version, epoch],
  )
  const attemptNodes =
    branch?.event === selection && branch.version === version && branch.epoch === epoch
      ? branch.rows.filter((a) => a.origin_event === selection)
      : []
  const [collapsed, setCollapsed] = useState<Set<number>>(new Set())
  const area = useRef<HTMLElement>(null)
  const seq = useRef(0)
  const lastLoad = useRef<Load | null>(null)
  const latest = useUiStore((s) => s.timelineFacts?.latest_event_id ?? 0)
  const read = useCallback(
    async (job: Load) => {
      const n = ++seq.current
      const epoch = useUiStore.getState().projectEpoch
      const current = () => seq.current === n && epoch === useUiStore.getState().projectEpoch
      lastLoad.current = job
      setBusy(true)
      setError('')
      try {
        let next = await api.executionGraph(job.query)
        if (!initialized.current && !job.append && current() && !next.nodes.some((n) => n.id === initial)) {
          next = await api.executionGraph({ ...job.query, event: initial, water: next.water, cursor: null })
        }
        if (current()) {
          setPage((old) => (job.append ? mergePage(old, next) : next))
          setVersion((v) => v + 1)
        }
      } catch (e) {
        if (current()) setError(errText(e))
      } finally {
        if (current()) setBusy(false)
      }
    },
    [initial],
  )
  const initialized = useRef(false)
  useEffect(() => {
    if (!active) return
    if (!initialized.current) {
      void read({ query: { event, water, cursor: null, limit: null }, append: false })
    }
    return () => {
      seq.current++
      setBusy(false)
    }
  }, [active, event, water, initial, read])
  useEffect(() => {
    if (page) initialized.current = true
  }, [page])
  const refresh = () => {
    if (!page) return
    if (page.next) {
      setVersion((v) => v + 1)
      return
    }
    const anchor = page.nodes.at(-1)?.id ?? page.root
    void read({ query: { event: anchor, water: null, cursor: null, limit: null }, append: true })
  }
  const actionAnchors = useMemo(() => {
    const anchors = new Map<string,number>()
    for(const n of page?.nodes ?? []) {
      if(n.action && (!anchors.has(n.action) || n.kind==='tool_called')) anchors.set(n.action,n.id)
    }
    return anchors
  },[page])
  const groups = useMemo(() => {
    const result = new Map<number, EvidenceNode[]>()
    for (const n of page?.nodes ?? []) {
      if(waterfall && n.kind==='action_timing' && n.action && actionAnchors.get(n.action)!==n.id) continue
      const group = result.get(n.turn)
      if (group) group.push(n)
      else result.set(n.turn, [n])
    }
    return result
  }, [page,waterfall,actionAnchors])
  const incoming = useMemo(() => {
    const byId = new Map<number, EvidenceEdge[]>()
    for (const e of page?.edges ?? []) {
      const row = byId.get(e.to)
      if (row) row.push(e)
      else byId.set(e.to, [e])
    }
    return byId
  }, [page])
  const chosen = page?.nodes.find((n) => n.id === selection)
  const visibleNodes = [...groups.values()].flat().filter((n) => !collapsed.has(n.turn))
  const focusable = visibleNodes.some((n) => n.id === selection) ? selection : visibleNodes[0]?.id
  const pendingFocus = useRef<number | null>(null)
  useEffect(() => {
    if (!active || pendingFocus.current === null) return
    const button = area.current?.querySelector<HTMLButtonElement>('[data-node="' + pendingFocus.current + '"]')
    if (button) {
      button.focus()
      pendingFocus.current = null
    } else {
      const target = page?.nodes.find((n) => n.id === pendingFocus.current)
      if (target && collapsed.has(target.turn)) {
        setCollapsed((old) => {
          const next = new Set(old)
          next.delete(target.turn)
          return next
        })
      }
    }
  }, [active, page, selection, collapsed])
  const focusNode = (id: number) => {
    pendingFocus.current = id
    select(id)
    const n = page?.nodes.find((x) => x.id === id)
    if (n) {
      setCollapsed((old) => {
        const next = new Set(old)
        next.delete(n.turn)
        return next
      })
    } else if (page) void read({ query: { event: id, water: page.water, cursor: null, limit: null }, append: false })
  }
  const move = (e: React.KeyboardEvent<HTMLButtonElement>) => {
    const nodes = Array.from(area.current?.querySelectorAll<HTMLButtonElement>('[data-node],[data-attempt-node]') ?? [])
    const i = nodes.indexOf(e.currentTarget)
    if (e.key === 'ArrowLeft') {
      e.preventDefault()
      if (e.currentTarget.dataset.attemptNode) {
        focusNode(selection)
        return
      }
      const turn = Number(e.currentTarget.dataset.turn)
      setCollapsed((old) => new Set(old).add(turn))
      area.current?.querySelector<HTMLButtonElement>('[data-segment="' + turn + '"]')?.focus()
      return
    }
    const j = ({ ArrowUp: i - 1, ArrowDown: i + 1, Home: 0, End: nodes.length - 1 } as Record<string, number>)[e.key]
    if (j !== undefined) {
      e.preventDefault()
      const next = nodes[Math.max(0, Math.min(nodes.length - 1, j))]
      next?.focus()
      if (next?.dataset.attemptNode) pick(next.dataset.attemptNode)
      else if (next) select(Number(next.dataset.node))
    }
  }
  const title = (n: EvidenceNode) =>
    t([n.kind === 'action_timing' ? 'actionTiming.title' : 'executionEvidence.' + n.kind, 'ev.' + n.kind, 'sys.' + n.kind], { defaultValue: n.kind }) +
    (n.kind === 'child' && n.gap === 'missing_dispatch' ? ' · ' + t('executionEvidence.missing_dispatch') : '')
  const [timedAttempts, setTimedAttempts] = useState<RequestAttempt[]>([])
  const zero = page ? parseTime(page.started_at) : 0
  const attemptEnd = timedAttempts.reduce((max,a) => {
    const m=a.timing, w=a.following_wait
    return Math.max(max,m ? m.started_ms + (m.elapsed_ms ?? a.live_elapsed_ms ?? 0) : zero,w ? w.started_ms + (w.elapsed_ms ?? w.live_elapsed_ms ?? 0) : zero)
  },zero)
  const actionRows = Object.values(page?.action_timings ?? {}).flatMap(rows => rows ?? [])
  // Parallel child dispatch and asynchronous shell handoff measure admission
  // to a worker, so neither competes with synchronous tool invocations.
  const comparable = new Set(page?.nodes.filter(n=>n.kind==='tool_called' && n.tool && !['bash','subagent'].includes(n.tool)).map(n=>n.action))
  const executions = Object.entries(page?.action_timings ?? {}).flatMap(([id,rows]) =>
    comparable.has(id) ? (rows ?? []).filter(s=>s.phase==='execution' && s.elapsed_ms!=null && s.ended_ms!=null && s.ended_ms>=s.started_ms) : [])
  const maxExecution = executions.length > 1 ? Math.max(...executions.map(s => s.elapsed_ms!)) : null
  const longest = executions.filter(s => s.elapsed_ms === maxExecution)
  const slowest = !page?.partial_actions?.length && longest.length === 1 ? longest[0].event : undefined
  const actionEnd = actionRows.reduce((end,s) => Math.max(end,s.started_ms + (s.elapsed_ms ?? 0),s.ended_ms ?? 0),zero)
  const total = page
    ? page.nodes.reduce((end, n) => {
        const elapsed = (parseTime(n.at) - parseTime(page.started_at)) / 1000
        return Number.isFinite(elapsed) ? Math.max(end, elapsed) : end
      }, Math.max(1,(Math.max(actionEnd,attemptEnd)-zero)/1000))
    : 1
  const label = t(waterfall ? 'executionEvidence.waterfall' : 'executionEvidence.detail')
  return (
    <section
      ref={area}
      aria-label={label}
      onKeyDown={(e) => {
        if (e.key === 'Escape' && onBack) {
          e.preventDefault()
          e.stopPropagation()
          onBack()
        }
      }}
      data-evidence-surface
      className="mx-auto my-3 flex max-w-[1080px] min-w-0 flex-col gap-3 rounded-lg border border-line-soft bg-surface p-3 text-[13px] text-ink"
    >
      <header className="flex flex-wrap items-center gap-2">
        <h2 className="mr-auto font-semibold">
          {label} #{page?.root ?? event}
        </h2>
        {!waterfall && (
          <Segmented value={mode} onValueChange={setMode} aria-label={t('executionEvidence.detail')}>
            {['graph', 'list'].map((m) => (
              <SegmentedItem key={m} value={m}>
                {t('executionEvidence.' + m)}
              </SegmentedItem>
            ))}
          </Segmented>
        )}
        {active && !waterfall && page && <SupportBundleExport key={epoch + '/' + page.root + '/' + page.water} root={page.root} water={page.water} />}
        {page && (
          <Button size="xs" disabled={busy} onClick={refresh}>
            {t(latest > page.water && !page.next ? 'runtime.newRows' : 'usage.refresh')}
          </Button>
        )}
      </header>
      {error && (
        <InlineError
          title={t('executionEvidence.unavailable')}
          desc={error}
          retryLabel={t('usage.refresh')}
          onRetry={() => lastLoad.current && void read(lastLoad.current)}
        />
      )}
      {busy && <p role="status">{t('app.loading')}</p>}
      {page && (
        <>
          <p className="text-[12px] text-ink-2">
            {t('executionEvidence.water', { water: page.water })} · {t('executionEvidence.unlinked')}
          </p>
          {page.nodes.some((n) => n.gap && n.gap !== 'discovery') && (
            <p role="status">
              {t('executionEvidence.partial')} ·{' '}
              {[...new Set(page.nodes.map((n) => n.gap).filter(Boolean))]
                .map((g) => t(['runtime.' + g, 'executionEvidence.' + g], { defaultValue: g ?? '' }))
                .join(' · ')}
            </p>
          )}
          {page.earlier && (
            <Button
              size="xs"
              onClick={() => {
                select(page.root)
                void read({ query: { event: page.root, water: page.water, cursor: null, limit: null }, append: false })
              }}
            >
              {t('executionEvidence.start')}
            </Button>
          )}
          <div className={waterfall ? 'min-w-0' : 'grid min-w-0 gap-4 @3xl:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]'}>
            <div className="min-w-0 space-y-3">
              {[...groups].map(([turn, nodes]) => (
                <section key={turn}>
                  <Button
                    size="xs"
                    variant="ghost"
                    data-segment={turn}
                    onKeyDown={(e) => {
                      if (e.key === 'ArrowRight') {
                        e.preventDefault()
                        focusNode(nodes[0].id)
                      }
                      if (e.key === 'ArrowLeft') {
                        e.preventDefault()
                        setCollapsed((old) => new Set(old).add(turn))
                      }
                    }}
                    aria-expanded={!collapsed.has(turn)}
                    onClick={() =>
                      setCollapsed((old) => {
                        const next = new Set(old)
                        if (next.has(turn)) next.delete(turn)
                        else next.add(turn)
                        return next
                      })
                    }
                  >
                    {t('executionEvidence.segment')} #{turn} · {nodes.length}
                  </Button>
                  {!collapsed.has(turn) && (waterfall || mode === 'list') && (
                    <ol className="space-y-1">
                      {nodes.map((n) => {
                        const edges = incoming.get(n.id) ?? []
                        const spans = n.action ? page.action_timings?.[n.action] ?? [] : []
                        const intervalEdges = edges.filter(e =>
                          !(e.relation === 'approval_wait' && spans.some(s=>s.phase==='approval')) &&
                          !(e.relation === 'execution' && spans.length))
                        const time = evidenceTime(n, intervalEdges, page.started_at)
                        return (
                          <li key={n.id} className="min-w-0 border-t border-line-soft py-1">
                            <div
                              className={
                                mode === 'graph' && !waterfall ? 'flex flex-wrap items-center gap-1' : 'space-y-1'
                              }
                            >
                              {edges.map((e) => (
                                <span key={e.from + '-' + e.relation} className="break-all text-[12px] text-ink-2">
                                  <button className="hx-focus underline" onClick={() => focusNode(e.from)}>
                                    #{e.from}
                                  </button>{' '}
                                  {t('executionEvidence.' + e.relation)} <code>{e.source}</code>
                                  {page.boundary.includes(e.from) && ' · ' + t('executionEvidence.boundary')}{' '}
                                  <span aria-hidden>→</span>{' '}
                                </span>
                              ))}
                              <button
                                data-node={n.id}
                                data-turn={turn}
                                tabIndex={n.id === focusable && !picked ? 0 : -1}
                                aria-pressed={selection === n.id && !picked}
                                onKeyDown={move}
                                className={
                                  nodeTone(n) +
                                  ' hx-focus max-w-full break-words rounded-md border border-line-soft px-2 py-1 text-left aria-pressed:bg-hover-2 aria-pressed:font-semibold'
                                }
                                onClick={() => {
                                  select(n.id)
                                  if (waterfall) onOpen?.(n.id, page.water)
                                }}
                              >
                                #{n.id} {title(n)} {n.tool}{' '}
                                {n.status &&
                                  ' · ' +
                                    t([(isDispatch(n) ? 'executionEvidence.dispatchState.' : 'runtime.') + n.status, 'executionEvidence.' + n.status], {
                                      defaultValue: n.status,
                                    })}
                              </button>
                            </div>
                            {waterfall && n.action && actionAnchors.get(n.action)===n.id && page.partial_actions?.includes(n.action) && <p>{t('executionEvidence.partial')}</p>}
                            {waterfall && n.action && actionAnchors.get(n.action)===n.id && spans.length > 0 &&
                              <ObservedActionTiming root={page.root} turn={n.turn} event={n.id} action={n.action} water={page.water} active={active} spans={spans} axis={{zero,span:total*1000}} slowest={slowest}/>}
                            {!waterfall && n.id === selection && attemptNodes.length > 0 && (
                              <ol className="ml-4 space-y-1 border-l border-line-soft pl-2">
                                {attemptNodes.map((a) => (
                                  <li key={a.request}>
                                    <AttemptNode attempt={a} picked={picked} onPick={pick} onKey={move} />
                                  </li>
                                ))}
                              </ol>
                            )}
                            {waterfall && timedAttempts.filter(a => a.origin_event === n.id).map(a => (
                              <div className="ml-3 space-y-1 border-l border-line-soft pl-2" key={a.request}>
                                <p><code>{a.request}</code> · {t('requestAttempts.states.'+(a.state??'unknown'))}</p>
                                <TimingFacts attempt={a}/>
                                {a.timing && a.timing.started_ms<zero && <p>{t('executionEvidence.clock')}</p> }
                                {a.timing && <TimingBar start={a.timing.started_ms} duration={a.timing.elapsed_ms ?? a.live_elapsed_ms} zero={zero} span={total*1000}/>}
                                {a.following_wait && <><WaitFacts afterEnd={a.timing?.ended_ms} wait={a.following_wait}/><TimingBar start={a.following_wait.started_ms} duration={a.following_wait.elapsed_ms ?? a.following_wait.live_elapsed_ms} zero={zero} span={total*1000}/></>}
                              </div>
                            ))}
                            {waterfall && (
                              <div className="relative my-1 h-2 rounded-full bg-canvas" aria-hidden>
                                <span
                                  className={time.end > time.start ? "absolute top-1 min-w-px border-t border-dashed border-ink-3" : "absolute h-2 min-w-px rounded-full bg-ink-3"}
                                  style={{
                                    left: Math.min(99, (time.start / total) * 100) + '%',
                                    width: ((time.end - time.start) / total) * 100 + '%',
                                  }}
                                />
                              </div>
                            )}
                            <p className="break-words text-[12px] text-ink-2">
                              <time>{fmtTime(n.at, true)}</time> · {t('executionEvidence.' + time.quality)}
                              {time.end > time.start && ' ≈ ' + (time.end - time.start) + ' s'}
                              {n.gap &&
                                n.gap !== 'discovery' &&
                                ' · ' + t(['runtime.' + n.gap, 'executionEvidence.' + n.gap], { defaultValue: n.gap })}
                            </p>
                          </li>
                        )
                      })}
                    </ol>
                  )}
                </section>
              ))}
              {waterfall && <RequestAttempts activation={{root:page.root,water:page.water}} active={active} onLoaded={setTimedAttempts}/> }
              {!waterfall && mode === 'graph' && (
                <DirectedGraph
                  nodes={visibleNodes}
                  origin={page.started_at}
                  incoming={incoming}
                  selected={selection}
                  attemptNodes={attemptNodes}
                  picked={picked}
                  onPick={pick}
                  tabStop={focusable}
                  title={title}
                  onChoose={select}
                  onKey={move}
                />
              )}
              {page.next && (
                <div>
                  <p>
                    {t('executionEvidence.partial')} · {t('executionEvidence.' + page.partial)}
                  </p>
                  <Button
                    size="sm"
                    disabled={busy}
                    onClick={() =>
                      void read({
                        query: { event: page.root, water: page.water, cursor: page.next, limit: null },
                        append: true,
                      })
                    }
                  >
                    {t('runtime.more')}
                  </Button>
                </div>
              )}
            </div>
            {!waterfall && (
              <div className="min-w-0 space-y-2">
                {chosen && (
                  <div className="space-y-1">
                    <h3 className="font-semibold">
                      {title(chosen)} #{selection}
                    </h3>
                    <p className="text-[12px] text-ink-2">
                      <time>{fmtTime(chosen.at, true)}</time> ·{' '}
                      {t(
                        'executionEvidence.' +
                          evidenceTime(chosen, incoming.get(selection) ?? [], page.started_at).quality,
                      )}
                    </p>
                    {(incoming.get(selection) ?? []).map((e) => (
                      <p key={e.from + e.relation} className="break-words text-[12px]">
                        <button className="hx-focus underline" onClick={() => focusNode(e.from)}>
                          #{e.from}
                        </button>{' '}
                        → #{selection} · {t('executionEvidence.' + e.relation)} · <code>{e.source}</code>
                        {page.boundary.includes(e.from) && ' · ' + t('executionEvidence.boundary')}
                      </p>
                    ))}
                    {page.edges
                      .filter((e) => e.from === selection)
                      .map((e) => (
                        <p key={e.to + e.relation} className="break-words text-[12px]">
                          #{selection} →{' '}
                          <button className="hx-focus underline" onClick={() => focusNode(e.to)}>
                            #{e.to}
                          </button>
                          {' · '}
                          {t('executionEvidence.' + e.relation)} · <code>{e.source}</code>
                        </p>
                      ))}
                  </div>
                )}
                {chosen &&
                  [
                    'request_envelope',
                    'model_request_checkpoint',
                    'provider_retry',
                    'net_wait_enter',
                    'net_wait_exit',
                    'tool_called',
                    'permission_asked',
                  ].includes(chosen.kind) && (
                    <RequestAttempts
                      key={version}
                      event={selection}
                      turn={chosen.turn}
                      active={active}
                      selected={picked}
                      onSelect={pick}
                      onLoaded={acceptAttempts}
                      hideEmpty={['tool_called', 'permission_asked'].includes(chosen.kind)}
                    />
                  )}
                <NodeDetail
                  root={page.root}
                  turn={chosen?.turn ?? page.root}
                  event={selection}
                  water={page.water}
                  version={version}
                  active={active}
                  onRelated={focusNode}
                  onNewer={chosen && (isDispatch(chosen) || chosen.tool === 'subagent') ? () => {
                    void read({query: {event: selection, water: null, cursor: null, limit: null}, append: false})
                  } : undefined}
                />
              </div>
            )}
          </div>
        </>
      )}
    </section>
  )
}

type AttemptNodeProps = {
  attempt: RequestAttempt
  picked: string | null
  onPick: (id: string) => void
  onKey: (e: React.KeyboardEvent<HTMLButtonElement>) => void
}
function AttemptNode({ attempt, picked, onPick, onKey }: AttemptNodeProps) {
  const { t } = useTranslation()
  return (
    <button
      data-attempt-node={attempt.request}
      aria-pressed={picked === attempt.request}
      tabIndex={picked === attempt.request ? 0 : -1}
      onClick={() => onPick(attempt.request)}
      onKeyDown={onKey}
      className="hx-focus max-w-full truncate rounded-md border border-line-soft bg-surface px-2 py-1 text-left text-[12px] aria-pressed:border-ink aria-pressed:font-semibold"
    >
      {attempt.request} ·{' '}
      {t('requestAttempts.states.' + (attempt.state ?? 'unknown'), { defaultValue: t('runtime.unknown') })}
    </button>
  )
}
function DirectedGraph({
  nodes,
  origin,
  incoming,
  selected,
  tabStop,
  attemptNodes,
  picked,
  onPick,
  title,
  onChoose,
  onKey,
}: {
  nodes: EvidenceNode[]
  origin: string
  incoming: Map<number, EvidenceEdge[]>
  selected: number
  tabStop?: number
  attemptNodes: RequestAttempt[]
  picked: string | null
  onPick: (id: string) => void
  title: (n: EvidenceNode) => string
  onChoose: (id: number) => void
  onKey: (e: React.KeyboardEvent<HTMLButtonElement>) => void
}) {
  const { t } = useTranslation()
  // Append-only rows preserve existing positions. Distinct lanes show the
  // read direction; every drawn path has two loaded endpoints and a proof.
  const positions = new Map<number, { x: number; y: number }>()
  const lines: { edge: EvidenceEdge; path: string }[] = []
  let width = 184
  const attempts: { a: RequestAttempt; x: number; y: number; path: string }[] = []
  const segmentLabels: { turn: number; y: number }[] = []
  let segmentSpace = 0
  nodes.forEach((n, i) => {
    const parents = (incoming.get(n.id) ?? []).filter((e) => positions.has(e.from))
    const x =
      Math.min(
        3,
        parents.reduce((depth, e) => Math.max(depth, Math.floor(positions.get(e.from)!.x / 64) + 1), 0),
      ) *
        64 +
      4
    if (i > 0 && nodes[i - 1].turn !== n.turn) {
      segmentLabels.push({ turn: n.turn, y: i * 52 + segmentSpace })
      segmentSpace += 24
    }
    const y = i * 52 + segmentSpace + 8
    positions.set(n.id, { x, y })
    width = Math.max(width, x + 180)
    if (n.id === selected) {
      for (const a of attemptNodes) {
        segmentSpace += 44
        const childY = y + 44 * (attempts.length + 1)
        attempts.push({
          a,
          x: x + 40,
          y: childY,
          path: 'M ' + (x + 12) + ' ' + (y + 32) + ' V ' + (childY + 14) + ' H ' + (x + 40),
        })
        width = Math.max(width, x + 224)
      }
    }
    for (const edge of parents) {
      const p = positions.get(edge.from)!
      lines.push({ edge, path: 'M ' + (p.x + 12) + ' ' + (p.y + 32) + ' V ' + (y + 16) + ' H ' + x })
    }
  })
  return (
    <div
      className="max-h-96 overflow-auto rounded-md border border-line-soft bg-canvas"
      aria-label={t('executionEvidence.graph')}
    >
      <div className="relative" style={{ minWidth: width, height: nodes.length * 52 + segmentSpace + 8 }}>
        <svg aria-hidden="true" className="pointer-events-none absolute inset-0 h-full w-full text-ink-3">
          {attempts.map(({ a, path }) => (
            <path
              key={a.request}
              d={path}
              fill="none"
              stroke="currentColor"
              strokeWidth={a.request === picked ? 2.5 : 1.5}
            />
          ))}
          {lines.map(({ edge, path }) => (
            <path
              key={edge.to + edge.relation}
              d={path}
              fill="none"
              stroke="currentColor"
              className={edge.from === selected || edge.to === selected ? 'text-ink' : undefined}
              strokeWidth={edge.from === selected || edge.to === selected ? 2.5 : 1.5}
            />
          ))}
        </svg>
        {segmentLabels.map((s) => (
          <span
            aria-hidden
            key={s.y}
            className="absolute left-1 rounded-md bg-canvas px-1 text-[12px] text-ink-2"
            style={{ top: s.y }}
          >
            {t('executionEvidence.segment')} #{s.turn}
          </span>
        ))}
        {nodes.map((n) => {
          const p = positions.get(n.id)!
          const label = '#' + n.id + ' ' + title(n) + (n.tool ? ' · ' + n.tool : '')
          return (
            <Fragment key={n.id}>
              <button
                data-node={n.id}
                data-turn={n.turn}
                tabIndex={tabStop === n.id && !picked ? 0 : -1}
                aria-pressed={selected === n.id && !picked}
                aria-label={[
                  label,
                  t('executionEvidence.segment') + ' #' + n.turn,
                  n.status && t([(isDispatch(n) ? 'executionEvidence.dispatchState.' : 'runtime.') + n.status, 'executionEvidence.' + n.status], { defaultValue: n.status }),
                  fmtTime(n.at, true),
                  t('executionEvidence.' + evidenceTime(n, incoming.get(n.id) ?? [], origin).quality),
                ]
                  .filter(Boolean)
                  .join(' · ')}
                title={label}
                onKeyDown={onKey}
                onClick={() => onChoose(n.id)}
                className={
                  nodeTone(n) +
                  ' hx-focus absolute h-8 max-w-44 truncate rounded-md border border-line-soft bg-surface px-2 text-left text-[12px] aria-pressed:border-ink aria-pressed:font-semibold'
                }
                style={{ left: p.x, top: p.y }}
              >
                {(incoming.get(n.id)?.length ?? 0) > 0 && <span aria-hidden>→ </span>}
                {label}
              </button>
              {n.id === selected &&
                attempts.map(({ a, x, y }) => (
                  <div key={a.request} className="absolute max-w-48" style={{ left: x, top: y }}>
                    <AttemptNode attempt={a} picked={picked} onPick={onPick} onKey={onKey} />
                  </div>
                ))}
            </Fragment>
          )
        })}
      </div>
    </div>
  )
}

function NodeDetail({
  root,
  turn,
  event,
  water,
  version,
  active,
  onRelated,
  onNewer,
}: {
  root: number
  turn: number
  event: number
  water: number
  version: number
  active: boolean
  onRelated: (id: number) => void
  onNewer?: () => void
}) {
  const { t } = useTranslation()
  const [detail, setDetail] = useState<EvidenceDetail | null>(null)
  const [error, setError] = useState('')
  const [retry, setRetry] = useState(0)
  const [diagnostics, setDiagnostics] = useState<string[]>([])
  const pending = useUiStore((s) => s.pending)
  useEffect(() => {
    if (!active) return
    let live = true
    const epoch = useUiStore.getState().projectEpoch
    const current = () => live && epoch === useUiStore.getState().projectEpoch
    setDetail(null)
    setError('')
    setDiagnostics([])
    void api
      .executionNode(root, event, water)
      .then((d) => {
        if (!current()) return
        setDetail(d)
        return api
          .diagnosticRecords('p1', null)
          .then((log) => {
            if (!current()) return
            const matches = log.records.filter((r) => {
              if (
                r.project_root !== useUiStore.getState().projectRoot ||
                r.project_generation !== useUiStore.getState().projectGeneration
              )
                return false
              const ref = r.reference
              return (
                (ref?.kind === 'event' && Number(ref.id) === event) ||
                (ref?.kind === 'action' && ref.id.id === d.action) ||
                (ref?.kind === 'item' && ref.id === d.question)
              )
            })
            setDiagnostics([
              ...matches.slice(0, 12).map((r) => r.ts + ' · ' + r.branch + ' · ' + r.code),
              ...(!matches.length ? [t('executionEvidence.noDiagnostic')] : []),
              ...(log.truncated || matches.length > 12 || log.dropped_lines ? [t('executionEvidence.partial')] : []),
            ])
          })
          .catch((e) => {
            if (current()) setDiagnostics([errText(e)])
          })
      })
      .catch((e) => {
        if (current()) setError(errText(e))
      })
    return () => {
      live = false
    }
  }, [active, root, event, water, version, retry, t])
  return (
    <aside aria-label={t('executionEvidence.node')} className="min-w-0 space-y-2 rounded-lg bg-canvas p-3">
      <h3 className="font-semibold">
        {t('executionEvidence.node')} #{event}
      </h3>
      {error && (
        <InlineError
          title={t('executionEvidence.unavailable')}
          desc={error}
          onRetry={() => setRetry((n) => n + 1)}
          retryLabel={t('usage.refresh')}
        />
      )}
      {detail?.event === event ? (
        <>
          {detail.action && <p className="font-mono">{detail.action}</p>}
          {detail.action && !!detail.action_timings?.length && <ObservedActionTiming root={root} turn={turn} event={event} action={detail.action} water={water} active={active} spans={detail.action_timings}/>}
          <dl className="grid min-w-0 grid-cols-[minmax(0,1fr)_minmax(0,2fr)] gap-x-2 gap-y-1">
            {detail.fields.map((f, i) => (
              <div className="contents" key={i}>
                <dt className="break-all text-ink-2">
                  {t('executionEvidence.field.' + f.name, { defaultValue: f.name })}
                </dt>
                <dd className="break-all font-mono">{f.value}</dd>
              </div>
            ))}
          </dl>
          {!detail.fields.length && <p>{t('executionEvidence.noMaterial')}</p>}
          {!!detail.child_dispatch.length && (
            <ul aria-label={t('executionEvidence.dispatch')}>
              {detail.child_dispatch.map((fact) => (
                <li key={fact.event}>
                  <Button size="xs" variant="ghost" onClick={() => onRelated(fact.event)}>
                    {fact.task && fact.task + ' · '}{t('executionEvidence.dispatchState.' + fact.state)} #{fact.event}
                  </Button>
                </li>
              ))}
            </ul>
          )}
          {!detail.truncated && detail.child_dispatch.some((f) => f.state === 'reserved' &&
            !detail.child_dispatch.some((r) => r.task === f.task && !['reserved', 'started'].includes(r.state))) &&
            <p>{t('executionEvidence.noReceipt')}</p>}
          {detail.current_state && (
            <p>
              {t('runtime.readAt', { time: fmtTime(detail.read_at, true) })} ·{' '}
              {t(['executionEvidence.' + detail.current_state, 'runtime.' + detail.current_state], {
                defaultValue: detail.current_state,
              })}
            </p>
          )}
          {detail.ledger_state && (
            <p>
              {t('runtime.readAt', { time: fmtTime(detail.read_at, true) })} · {detail.ledger_state} ·{' '}
              {t('runtime.cost')} {detail.known_cost_mc === null ? t('runtime.unknown') : fmtYuan(detail.known_cost_mc)}
            </p>
          )}
          {detail.question && (
            <p>
              {detail.question} · {t('runtime.readAt', { time: fmtTime(detail.read_at, true) })} ·{' '}
              {t(
                detail.queued === null
                  ? 'runtime.unknown'
                  : detail.queued
                    ? 'executionEvidence.queued'
                    : 'executionEvidence.closed',
              )}
            </p>
          )}
          {detail.gap && (
            <p>{t(['executionEvidence.' + detail.gap, 'runtime.' + detail.gap], { defaultValue: detail.gap })}</p>
          )}
          {active && detail.screenshot_path && (
            <DesktopToolDetails projectId="p1" output={{ result: { screenshot_path: detail.screenshot_path } }} />
          )}
          {detail.truncated && <p>{t('executionEvidence.partial')}</p>}
          {detail.outside_water && (
            <p>
              {t('executionEvidence.outside')}{' '}
              {onNewer && <Button size="xs" variant="ghost" onClick={onNewer}>{t('usage.refresh')}</Button>}
            </p>
          )}
          {!!detail.related_events.length && (
            <div>
              {t('executionEvidence.related')}{' '}
              {detail.related_events.map((id) => (
                <Button key={id} size="xs" variant="ghost" onClick={() => onRelated(id)}>
                  #{id}
                </Button>
              ))}
            </div>
          )}
          <div>
            <h4 className="font-medium">{t('executionEvidence.diagnostics')}</h4>
            {diagnostics.map((s, i) => (
              <p key={i} className="break-words text-[12px] text-ink-2">
                {s}
              </p>
            ))}
          </div>
          <div className="flex flex-wrap gap-2">
            {detail.can_locate && (
              <Button
                size="sm"
                onClick={() => {
                  const epoch = useUiStore.getState().projectEpoch
                  useUiStore.getState().showConversation()
                  requestAnimationFrame(() => {
                    if (epoch === useUiStore.getState().projectEpoch)
                      window.dispatchEvent(new CustomEvent(EVIDENCE_TIMELINE_JUMP_EVENT, { detail: event }))
                  })
                }}
              >
                {t('executionEvidence.locate')}
              </Button>
            )}
            {detail.question && detail.queued && pending.some((q) => q.id === detail.question) && (
              <Button
                size="sm"
                onClick={() => window.dispatchEvent(new CustomEvent(LOCATE_PENDING_EVENT, { detail: detail.question }))}
              >
                {t('executionEvidence.item')}
              </Button>
            )}
          </div>
        </>
      ) : (
        !error && <p role="status">{t('app.loading')}</p>
      )}
    </aside>
  )
}
