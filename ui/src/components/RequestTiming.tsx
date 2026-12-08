import { useTranslation } from 'react-i18next'
import type { RequestAttempt } from '../gen/RequestAttempt'
import type { RequestWait } from '../gen/RequestWait'

const millis = (ms: number) => ms + ' ms'
function clock(ms: number, language: string) {
  if (!Number.isFinite(new Date(ms).getTime())) return '—'
  return new Intl.DateTimeFormat(language, {
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    fractionalSecondDigits: 3,
    hourCycle: 'h23',
  }).format(ms)
}

export function TimingFacts({ attempt: a }: { attempt: RequestAttempt }) {
  const { t, i18n } = useTranslation()
  const m = a.timing
  if (!m)
    return (
      <p>
        {t(a.state === 'not_sent' ? 'requestAttempts.states.not_sent' : 'timing.unmeasured')}
        {a.purpose === 'artist_image' && ' · ' + t('timing.first') + ' · ' + t('timing.non_streaming')}
      </p>
    )
  const live = a.live_elapsed_ms
  const duration = m.elapsed_ms ?? live
  const first = m.first_ms == null ? '' : millis(m.first_ms) + ' · '
  const output = m.output === 'awaiting' && live == null ? t('runtime.unknown') : t('timing.' + m.output)
  return (
    <div className="space-y-0.5 text-[12px] tabular-nums" data-request-timing={a.request}>
      <p>
        {t('timing.' + m.source)} · {clock(m.started_ms, i18n.language)} →{' '}
        {m.ended_ms != null
          ? clock(m.ended_ms, i18n.language)
          : t(live != null ? 'timing.inFlight' : 'timing.endUnknown')}
        {duration != null && ' · ' + millis(duration)}
        {m.end_state && m.end_state !== a.state && ' · ' + t('requestAttempts.states.' + m.end_state)}
        {m.ended_ms != null && m.ended_ms < m.started_ms && ' · ' + t('executionEvidence.clock')}
      </p>
      <p>
        {t('timing.first')} · {first}
        {output}
      </p>
    </div>
  )
}
export function WaitFacts({ wait: w, afterEnd }: { wait: RequestWait; afterEnd?: number | null }) {
  const { t, i18n } = useTranslation()
  const duration = w.elapsed_ms ?? w.live_elapsed_ms
  return (
    <p className="text-[12px] tabular-nums" data-request-wait={w.after_request}>
      {t('timing.' + w.kind)} · {t('timing.after', { request: w.after_request })} · {clock(w.started_ms, i18n.language)}{' '}
      →{' '}
      {w.ended_ms == null
        ? t(w.live_elapsed_ms != null ? 'timing.inFlight' : 'timing.endUnknown')
        : clock(w.ended_ms, i18n.language)}
      {duration != null && ' · ' + millis(duration)}
      {w.before_request && ' → ' + w.before_request}
      {w.reason && ' · ' + t('timing.exit.' + w.reason)}
      {((afterEnd != null && w.started_ms < afterEnd) ||
        (w.ended_ms != null &&
          (w.ended_ms < w.started_ms || (w.next_started_ms != null && w.next_started_ms < w.ended_ms)))) &&
        ' · ' + t('executionEvidence.clock')}
    </p>
  )
}

export function TimingBar({
  start,
  duration,
  zero,
  span,
  rough = false,
}: {
  start: number
  duration: number | null
  zero: number
  span: number
  rough?: boolean
}) {
  if (start < zero) return null
  const left = Math.min(100, (100 * (start - zero)) / span)
  return (
    <div aria-hidden className="relative h-1 overflow-hidden rounded-full bg-canvas">
      <span
        className={rough ? "absolute min-w-px border-t border-dashed border-ink-3" : "absolute h-1 min-w-px bg-ink-2"}
        style={{ left: left + '%', width: Math.min(100 - left, (100 * (duration ?? 0)) / span) + '%' }}
      />
    </div>
  )
}
