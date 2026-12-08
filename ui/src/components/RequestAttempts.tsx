import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { api, errText } from '../api'
import type { AttemptCursor } from '../gen/AttemptCursor'
import type { AttemptPage } from '../gen/AttemptPage'
import type { RequestAttempt } from '../gen/RequestAttempt'
import type { AttemptScope } from '../gen/AttemptScope'
import { useUiStore } from '../store'
import { fmtTime, MC_PER_YUAN } from '../usage'
import { TimingFacts, WaitFacts } from './RequestTiming'
import { Button } from './ui/button'
import { InlineError } from './ui/inline-error'

type Props = {
  turn?: number
  activation?: { root: number; water: number }
  event?: number
  gaps?: boolean
  active: boolean
  hideEmpty?: boolean
  selected?: string | null
  onSelect?: (request: string) => void
  onImageBooked?: () => void
  onLoaded?: (rows: RequestAttempt[]) => void
}

export function RequestAttempts(props: Props) {
  const root = useUiStore((s) => s.projectRoot)
  const generation = useUiStore((s) => s.projectGeneration)
  const epoch = useUiStore((s) => s.projectEpoch)
  return (
    <AttemptResults
      key={JSON.stringify([
        root,
        generation,
        epoch,
        props.event,
        props.gaps,
        props.activation?.root,
        props.activation?.water,
      ])}
      {...props}
    />
  )
}

function needsRefresh(a: RequestAttempt) {
  return a.state === 'pending' || a.live_elapsed_ms != null || a.following_wait?.live_elapsed_ms != null
}

function AttemptResults({
  activation,
  turn,
  event,
  gaps,
  active,
  hideEmpty,
  selected,
  onSelect,
  onLoaded,
  onImageBooked,
}: Props) {
  const { t, i18n } = useTranslation()
  const [page, setPage] = useState<AttemptPage | null>(null)
  const [cursor, setCursor] = useState<AttemptCursor | null>(null)
  const rootId = activation?.root
  const water = activation?.water
  const [retry, setRetry] = useState(0)
  const [busy, setBusy] = useState(true)
  const [error, setError] = useState('')
  const area = useRef<HTMLElement>(null)
  const slices = useRef(new Map<number, { cursor: AttemptCursor | null; page: AttemptPage }>())
  useEffect(() => {
    if (!active) return
    let live = true
    const epoch = useUiStore.getState().projectEpoch
    const current = () => live && useUiStore.getState().projectEpoch === epoch
    const scope: AttemptScope =
      rootId != null && water != null
        ? { kind: 'activation', root: rootId, water }
        : event !== undefined
          ? { kind: 'event', event }
          : { kind: gaps ? 'image_gaps' : 'detached' }
    setBusy(true)
    setError('')
    // The current cursor can be on a later page when an earlier send
    // settles. Reload those live slices by their original cursor.
    const queries = new Map<number, AttemptCursor | null>([[cursor?.after ?? 0, cursor]])
    for (const [pos, slice] of slices.current) {
      if (slice.page.attempts.some(needsRefresh)) queries.set(pos, slice.cursor)
    }
    void Promise.all(
      [...queries].map(async ([pos, c]) => ({
        pos,
        cursor: c,
        page: await api.requestAttempts({ scope, cursor: c, limit: 40 }),
      })),
    )
      .then((updates) => {
        if (!current()) return
        for (const slice of updates) {
          // Reduced motion holds each live indicator at its sampled position.
          // Still collect first output and terminal receipts while focused.
          const old = slices.current.get(slice.pos)
          if (
            onImageBooked &&
            old?.page.attempts.some(
              (a) =>
                a.state === 'pending' &&
                a.origin_event != null &&
                !slice.page.missing_image_events.includes(a.origin_event),
            )
          )
            onImageBooked()
          if (old && window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
            const previous = new Map(old.page.attempts.map((a) => [a.request, a]))
            slice.page = {
              ...slice.page,
              attempts: slice.page.attempts.map((a) => {
                const prior = previous.get(a.request)
                if (!prior) return a
                const wait = a.following_wait
                return {
                  ...a,
                  live_elapsed_ms: a.live_elapsed_ms != null ? (prior.live_elapsed_ms ?? a.live_elapsed_ms) : null,
                  following_wait:
                    wait?.live_elapsed_ms != null && prior.following_wait?.live_elapsed_ms != null
                      ? { ...wait, live_elapsed_ms: prior.following_wait.live_elapsed_ms }
                      : wait,
                }
              }),
            }
          }
          slices.current.set(slice.pos, slice)
        }
        const next = slices.current.get(cursor?.after ?? 0)!.page
        const attempts = new Map<string, RequestAttempt>()
        const gaps = new Set<number>()
        for (const slice of slices.current.values()) {
          for (const a of slice.page.attempts) attempts.set(a.request, a)
          for (const id of slice.page.missing_image_events) gaps.add(id)
        }
        setPage({ ...next, attempts: [...attempts.values()], missing_image_events: [...gaps] })
      })
      .catch((e) => {
        if (current()) setError(errText(e))
      })
      .finally(() => {
        if (current()) setBusy(false)
      })
    return () => {
      live = false
    }
  }, [active, cursor, event, gaps, retry, rootId, water, onImageBooked])
  const awaitingReceipt = page?.awaiting_image_receipt || page?.attempts.some(needsRefresh)
  const activeRoot = useUiStore((s) =>
    s.timelineFacts?.active_turns.some(
      (row) =>
        row.start_event_id === rootId ||
        row.start_event_id === turn ||
        page?.attempts.some((a) => a.turn_id === row.start_event_id),
    ),
  )
  useEffect(() => {
    if (!active || !(awaitingReceipt || activeRoot) || !page) return
    const motion = window.matchMedia('(prefers-reduced-motion: reduce)')
    let timer: ReturnType<typeof setTimeout> | undefined
    let inView = true
    const visible = () => inView && !document.hidden && document.hasFocus()
    const schedule = () => {
      clearTimeout(timer)
      if (visible()) timer = setTimeout(() => setRetry((n) => n + 1), motion.matches ? 2500 : 1000)
    }
    const returned = () => {
      if (visible()) setRetry((n) => n + 1)
      schedule()
    }
    // In waterfall mode the pager can be below the fold while visible rows
    // are live. Observe the evidence panel containing the rows.
    const target = rootId != null ? area.current?.closest('[data-evidence-surface]') : area.current
    const observer =
      typeof IntersectionObserver === 'undefined'
        ? null
        : new IntersectionObserver((entries) => {
            const wasVisible = inView
            inView = entries.some((entry) => entry.isIntersecting)
            if (!wasVisible && inView) returned()
            else schedule()
          })
    if (target) observer?.observe(target)
    schedule()
    document.addEventListener('visibilitychange', returned)
    window.addEventListener('focus', returned)
    window.addEventListener('blur', schedule)
    motion.addEventListener('change', schedule)
    return () => {
      clearTimeout(timer)
      observer?.disconnect()
      document.removeEventListener('visibilitychange', returned)
      window.removeEventListener('focus', returned)
      window.removeEventListener('blur', schedule)
      motion.removeEventListener('change', schedule)
    }
  }, [active, awaitingReceipt, activeRoot, page, rootId])
  useEffect(() => {
    if (page) onLoaded?.(page.attempts)
  }, [page, onLoaded])
  useEffect(() => {
    if (!selected) return
    const detail = Array.from(area.current?.querySelectorAll('details') ?? []).find(
      (d) => d.dataset.receipt === selected,
    )
    if (detail) detail.open = true
  }, [selected, page])
  if (hideEmpty && page && !page.attempts.length && !page.next && !error) return null
  const unknown = t('runtime.unknown')
  const money = new Intl.NumberFormat(i18n.language, { style: 'currency', currency: 'CNY', maximumFractionDigits: 5 })
  return (
    <section ref={area} className="min-w-0 space-y-2" aria-label={t('requestAttempts.title')}>
      {event !== undefined && <h4 className="font-semibold">{t('requestAttempts.title')}</h4>}
      {error && (
        <InlineError
          title={t('runtime.error')}
          desc={error}
          onRetry={() => setRetry((n) => n + 1)}
          retryLabel={t('usage.refresh')}
        />
      )}
      {busy && !page && <p role="status">{t('app.loading')}</p>}
      {page && (
        <>
          {!activation && (
            <ul className="space-y-1">
              {page.attempts.map((a) => {
                const cost =
                  a.cost_known || a.state === 'not_sent'
                    ? money.format(a.booked_mc / MC_PER_YUAN)
                    : a.booked_mc
                      ? money.format(a.booked_mc / MC_PER_YUAN) + ' · ' + t('usage.unknownCost')
                      : t('usage.unknownCost')
                const purpose = a.purpose
                  ? t(
                      [
                        'requestAttempts.purpose.' + a.purpose,
                        'modelRecovery.purpose.' + a.purpose,
                        'judgeFailure.purpose.' + a.purpose,
                      ],
                      { defaultValue: a.purpose },
                    )
                  : unknown
                const fields = [
                  [t('requestAttempts.use'), purpose],
                  [
                    t('requestAttempts.origin'),
                    [
                      t('requestAttempts.causes.' + (a.origin_kind ?? 'legacy'), { defaultValue: unknown }),
                      a.origin_event && '#' + a.origin_event,
                      a.origin_ref,
                    ]
                      .filter(Boolean)
                      .join(' · '),
                  ],
                  [t('executionEvidence.field.model_slot'), a.slot ?? unknown],
                  [t('requestAttempts.configured'), a.configured_model ?? unknown],
                  [t('requestAttempts.observed'), a.observed_model ?? unknown],
                  [t('requestAttempts.tokens'), [a.input_tokens ?? unknown, a.output_tokens ?? unknown].join(' / ')],
                  [
                    t('requestAttempts.rates'),
                    [a.input_per_1k_mc, a.output_per_1k_mc]
                      .map((rate) => (rate === null ? unknown : money.format(rate / MC_PER_YUAN)))
                      .join(' / '),
                  ],
                  ...(a.error_code || a.http_status
                    ? [[t('executionEvidence.field.code'), [a.error_code, a.http_status].filter(Boolean).join(' · ')]]
                    : []),
                ]
                return (
                  <li key={a.request}>
                    <details
                      data-receipt={a.request}
                      onToggle={(e) => {
                        if (e.currentTarget.open) onSelect?.(a.request)
                      }}
                      className="rounded-md border border-line-soft p-2"
                    >
                      <summary className="hx-focus cursor-pointer break-words">
                        <code>{a.request}</code> ·{' '}
                        {t('requestAttempts.states.' + (a.state ?? 'unknown'), { defaultValue: unknown })} · {cost}
                      </summary>
                      <dl className="mt-2 grid grid-cols-[minmax(0,1fr)_minmax(0,2fr)] gap-x-2 gap-y-1">
                        {fields.map(([label, value]) => (
                          <div className="contents" key={label}>
                            <dt className="text-ink-2">{label}</dt>
                            <dd className="break-words">{value}</dd>
                          </div>
                        ))}
                      </dl>
                      <TimingFacts attempt={a} />
                      {a.following_wait && <WaitFacts afterEnd={a.timing?.ended_ms} wait={a.following_wait} />}
                    </details>
                  </li>
                )
              })}
            </ul>
          )}
          {page.missing_image_events.map((id) => (
            <p key={id}>
              #{id} · {t('requestAttempts.noReceipt')}
            </p>
          ))}
          {!activation && !page.attempts.length && !page.missing_image_events.length && !page.next && (
            <p>{t(event === undefined ? 'requestAttempts.empty' : 'requestAttempts.noProof')}</p>
          )}
          {page.next && (
            <Button size="xs" disabled={busy} onClick={() => setCursor(page.next)}>
              {t('runtime.more')}
            </Button>
          )}
          {!activation && (
            <p className="text-[12px] text-ink-3">{t('runtime.readAt', { time: fmtTime(page.read_at, true) })}</p>
          )}
        </>
      )}
    </section>
  )
}

export function DetachedAttempts({ active }: { active: boolean }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [gaps, setGaps] = useState(false)
  const [bookings, setBookings] = useState(0)
  const refreshBooked = useCallback(() => setBookings((n) => n + 1), [])
  return (
    <details onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary className="hx-focus cursor-pointer">{t('requestAttempts.detached')}</summary>
      {open && (
        <div className="mt-2 space-y-2">
          <p className="text-ink-2">{t('requestAttempts.coverage')}</p>
          <RequestAttempts key={bookings} active={active} />
          <details onToggle={(e) => setGaps(e.currentTarget.open)}>
            <summary className="hx-focus cursor-pointer">{t('requestAttempts.imageGaps')}</summary>
            {gaps && <RequestAttempts active={active} gaps onImageBooked={refreshBooked} />}
          </details>
        </div>
      )}
    </details>
  )
}
