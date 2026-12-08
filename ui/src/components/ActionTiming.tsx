import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { api } from '../api'
import { useUiStore } from '../store'
import type { ActionInterval } from '../gen/ActionInterval'
import { Icon } from './Icon'
import { TimingBar } from './RequestTiming'

type Axis = { zero: number; span: number }
type Sample = { scope: string; water: number; spans: ActionInterval[]; state?: string }

export function ActionTiming({ spans, axis, slowest }: {
  spans: ActionInterval[]
  axis?: Axis
  slowest?: number
}) {
  const { t } = useTranslation()
  return (
    <ul className="space-y-1 text-[12px] tabular-nums">
      {spans.map((s, index) => {
        const previous = spans[index - 1]
        const reversed =
          (previous && s.started_ms < (previous.ended_ms ?? previous.started_ms)) ||
          (s.ended_ms != null && s.ended_ms < s.started_ms) ||
          (axis && s.started_ms < axis.zero)
        const rough = s.elapsed_ms == null && s.ended_ms != null && !reversed
        const duration = s.elapsed_ms ?? s.live_elapsed_ms ?? (rough ? s.ended_ms! - s.started_ms : null)
        const waiting = s.phase === 'approval' || s.phase === 'queue'
        let value = t(s.ended_ms == null ? 'timing.endUnknown' : 'timing.unmeasured')
        if (s.elapsed_ms != null) value = s.elapsed_ms + ' ms'
        else if (rough && duration != null)
          value = duration < 1000 ? t('executionEvidence.sameSecond') : '≈ ' + Math.round(duration / 1000) + ' s'
        else if (s.live) value = t(waiting ? 'executionEvidence.queued' : 'timing.inFlight')
        return (
          <li key={s.event + '-' + s.phase} data-action-phase={s.phase}>
            <span className={s.phase === 'approval' ? 'inline-flex items-center gap-1 text-orange-ink' : undefined}>
              {s.phase === 'approval' && <Icon name="shield" size={12} />}
              {t('actionTiming.' + s.phase)}
            </span>
            {' · '}{value}
            {s.live && s.live_elapsed_ms != null && ' · ' + s.live_elapsed_ms + ' ms'}
            {reversed && ' · ' + t('executionEvidence.clock')}
            {s.phase === 'execution' && slowest === s.event && ' · ' + t('actionTiming.slowest')}
            {axis && !reversed && (
              <TimingBar start={s.started_ms} duration={duration} zero={axis.zero} span={axis.span} rough={rough} />
            )}
          </li>
        )
      })}
    </ul>
  )
}

export function ObservedActionTiming({ root, turn, event, action, water, spans, active, axis, slowest, detachedState }: {
  root: number | null
  turn: number | null
  event: number
  action: string
  water: number
  spans: ActionInterval[]
  active: boolean
  axis?: Axis
  slowest?: number
  detachedState?: string
}) {
  const { t } = useTranslation()
  const epoch = useUiStore(s => s.projectEpoch)
  const scope = JSON.stringify([epoch, root, turn, event, action, water])
  const [sample, setSample] = useState<Sample | null>(null)
  const area = useRef<HTMLDivElement>(null)
  const current = sample?.scope === scope ? sample : null
  const rows = current?.spans ?? spans
  const state = current?.state ?? detachedState
  const awaiting = (root == null && ['pending', 'authorized', 'executing'].includes(state ?? '')) ||
    rows.some(s => s.live || (s.ended_ms == null && (s.phase === 'approval' || s.phase === 'queue')))

  useEffect(() => {
    if (!active || !awaiting) return
    let valid = true
    let inView = true
    let reading = false
    let timer: ReturnType<typeof setTimeout> | undefined
    const motion = window.matchMedia('(prefers-reduced-motion: reduce)')
    const visible = () => valid && inView && !document.hidden && document.hasFocus()
    function schedule() {
      clearTimeout(timer)
      if (visible()) timer = setTimeout(read, motion.matches ? 2500 : 1000)
    }
    async function read() {
      if (!visible() || reading) return
      reading = true
      try {
        let next: Sample
        if (root == null) {
          const detail = await api.detachedActionTiming(event)
          if (detail?.action !== action) return
          next = { scope, water, spans: detail.intervals, state: detail.state }
        } else {
          const page = await api.executionGraph({ event, water: null, cursor: null, limit: 1 })
          const anchor = page.nodes[0]
          const observed = page.action_timings[action]
          if (page.root !== root || anchor?.id !== event || anchor.turn !== turn || anchor.action !== action || !observed)
            return
          next = { scope, water: page.water, spans: observed }
        }
        if (!visible() || epoch !== useUiStore.getState().projectEpoch) return
        setSample(old => {
          if (!motion.matches) return next
          const prior = old?.scope === scope ? old.spans : spans
          return {
            ...next,
            spans: next.spans.map(row => {
              const previous = prior.find(p => p.phase === row.phase && p.event === row.event)
              return row.live && previous?.live && previous.live_elapsed_ms != null
                ? { ...row, live_elapsed_ms: previous.live_elapsed_ms }
                : row
            }),
          }
        })
      } catch {
        // A failed foreground read retains the last sample from this project opening.
      } finally {
        reading = false
        schedule()
      }
    }
    const observer = typeof IntersectionObserver === 'undefined' ? null : new IntersectionObserver(entries => {
      inView = entries.some(e => e.isIntersecting)
      schedule()
    })
    if (area.current) observer?.observe(area.current)
    schedule()
    window.addEventListener('focus', read)
    window.addEventListener('blur', schedule)
    document.addEventListener('visibilitychange', schedule)
    return () => {
      valid = false
      clearTimeout(timer)
      observer?.disconnect()
      window.removeEventListener('focus', read)
      window.removeEventListener('blur', schedule)
      document.removeEventListener('visibilitychange', schedule)
    }
  }, [scope, epoch, root, turn, event, action, active, awaiting, spans, water])

  const newer = current != null && current.water > water
  return (
    <div ref={area}>
      {state && <p>{t('executionEvidence.' + state, { defaultValue: state })}</p>}
      {root == null && rows.length === 0 && <p>{t('timing.unmeasured')}</p>}
      {newer && <p className="text-[12px] text-ink-2">{t('executionEvidence.water', { water: current.water })}</p>}
      <ActionTiming spans={rows} axis={axis} slowest={newer ? undefined : slowest} />
    </div>
  )
}
