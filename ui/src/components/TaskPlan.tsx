import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { TaskProgressEntry } from '../gen/TaskProgressEntry'
import type { PlanScope } from '../taskProgress'
import { useTaskProgress } from '../taskProgress'
import { bindingFor, formatBinding, matches } from '../keymap'
import { liveTurnKey } from '../liveTurn'
import { useUiStore } from '../store'
import { Icon, type IconName } from './Icon'
import { InlineError } from './ui/inline-error'
import { Badge } from './ui/badge'
import { Skeleton } from './ui/skeleton'
import { ToolEvidenceLink } from './ToolEvidenceLink'
import {
  Trace,
  TraceLine,
  TraceIcon,
  TraceTitle,
  TraceDescription,
  TraceCollapsible,
  TraceCollapsibleTrigger,
  TraceCollapsibleContent,
} from './ui/trace'

const icons: Record<string, IconName> = {
  open: 'clock',
  in_progress: 'arrow-right',
  blocked: 'pause',
  done: 'circle-check',
  stopped: 'close',
  interrupted: 'pause',
  failed: 'circle-x',
  running: 'clock',
}
function Step({
  entry,
  active,
  paused = false,
}: {
  entry: TaskProgressEntry
  active: boolean
  paused?: boolean
}) {
  const { t } = useTranslation()
  const child = entry.kind === 'subagent'
  const state = entry.status
  const trace =
    state === 'done'
      ? undefined
      : state === 'failed'
        ? 'error'
        : state === 'in_progress' && active
          ? 'running'
          : 'pending'
  const label = state === 'in_progress' && paused ? t('taskPlan.paused') : t('taskPlan.state.' + state)
  return (
    <li className="min-w-0 py-1">
      <TraceLine status={trace} className="flex-wrap opacity-100">
        <TraceIcon>
          <Icon name={icons[state] ?? 'info'} size={14} />
        </TraceIcon>
        <TraceTitle className="min-w-0 whitespace-normal [overflow-wrap:anywhere]">{entry.title}</TraceTitle>
        <Badge
          variant={
            state === 'blocked'
              ? 'warn'
              : state === 'failed'
                ? 'err'
                : state === 'in_progress' && active
                  ? 'info'
                  : 'neutral'
          }
        >
          {label}
        </Badge>
      </TraceLine>
      {entry.note && <TraceDescription>{entry.note}</TraceDescription>}
      {entry.stop_reason && entry.stop_reason !== entry.note && (
        <TraceDescription>{entry.stop_reason}</TraceDescription>
      )}
      {state === 'stopped' && !entry.stop_reason && (
        <TraceDescription>{t('taskPlan.noStopReason')}</TraceDescription>
      )}
      {child && entry.in_flight !== false && (
        <TraceDescription>
          {t(entry.in_flight ? 'taskPlan.waiting' : 'taskPlan.unknownChild')}
        </TraceDescription>
      )}
      {!child && state === 'done' && !entry.evidence?.length && (
        <TraceDescription>{t('taskPlan.selfReported')}</TraceDescription>
      )}
      {entry.evidence?.map((e) => (
        <div key={e.action_id}>
          <ToolEvidenceLink id={e.event_id} label={t('taskPlan.evidence')} />
        </div>
      ))}
    </li>
  )
}
export function TaskPlan({
  scope,
  active,
  mark,
  turn,
}: {
  scope: PlanScope
  active: boolean
  mark: number
  turn?: number
}) {
  const { t } = useTranslation()
  const { view, choose, retry } = useTaskProgress(scope, mark, active)
  const role = useUiStore((s) => s.team.find((a) => a.id === scope.agent)?.role ?? scope.agent)
  const sleeping = useUiStore((s) => s.team.find((a) => a.id === scope.agent)?.status === 'sleeping')
  const key = liveTurnKey(scope.agent, turn)
  const streaming = useUiStore(
    (s) => turn !== undefined && !s.streamDone[key] && Boolean(s.streams[key] || s.thinkings[key]),
  )
  const paused = active && (sleeping || view.last?.project_paused === true)
  const running = active && streaming && !paused && !view.unverified && view.last?.project_paused === false
  const counts = view.last?.counts
  const total = counts ? counts.open + counts.in_progress + counts.blocked + counts.done + counts.stopped : 0
  const current = view.unverified
    ? t('taskPlan.unverified')
    : counts && total
      ? t('taskPlan.counts', { done: counts.done, total, blocked: counts.blocked })
      : ''
  const [spoken, setSpoken] = useState('')
  useEffect(() => {
    const id = setTimeout(() => setSpoken(current), 2000)
    return () => clearTimeout(id)
  }, [current])
  if (!view.unverified && !view.last)
    return (
      <div role="status" aria-label={t('taskPlan.loading')} aria-busy="true">
        <Skeleton className="h-5 w-32" />
      </div>
    )
  if (!view.unverified && !total) return null
  const open = view.choice ?? active
  const entries = view.last?.entries ?? []
  const title = (label: string, action: 'taskPlanToggle' | 'taskPlanRefresh') =>
    [label, formatBinding(bindingFor(action))].filter(Boolean).join(' · ')
  return (
    <section
      className="task-plan min-w-0 py-2"
      aria-label={t('taskPlan.title')}
      aria-busy={view.loading}
      onKeyDown={(e) => {
        if (matches(e, bindingFor('taskPlanRefresh')) && view.unverified && !view.loading) {
          e.preventDefault()
          retry()
        }
      }}
    >
      <Trace>
        <TraceCollapsible open={open} onOpenChange={choose}>
          <TraceCollapsibleTrigger
            className="hx-focus min-h-6 max-w-full flex-wrap"
            title={title(t('taskPlan.toggle'), 'taskPlanToggle')}
            onKeyDown={(e) => {
              if (matches(e, bindingFor('taskPlanToggle'))) {
                e.preventDefault()
                choose(!open)
              }
            }}
          >
            <TraceLine status="pending" className="flex-wrap opacity-100">
              <TraceIcon>
                <Icon name="list" size={15} />
              </TraceIcon>
              <TraceTitle>{t('taskPlan.title')}</TraceTitle>
              <span>
                {role} · {scope.agent} · #{scope.root}
              </span>
              {current && <span>{current}</span>}
              {!view.unverified && counts && counts.stopped > 0 && (
                <span>{t('taskPlan.stoppedCount', { n: counts.stopped })}</span>
              )}
            </TraceLine>
          </TraceCollapsibleTrigger>
          <TraceCollapsibleContent>
            {view.unverified && (
              <InlineError
                title={t('taskPlan.unverified')}
                onRetry={retry}
                retrying={view.loading}
                retryLabel={t('taskPlan.retry')}
                retryTitle={title(t('taskPlan.retry'), 'taskPlanRefresh')}
              />
            )}
            {view.unverified && counts && <p>{t('taskPlan.stale')}</p>}
            {view.loading && view.last && <p>{t('taskPlan.loading')}</p>}
            {entries.some((e) => e.kind === 'manual') && (
              <ol aria-label={t('taskPlan.title')}>
                {entries
                  .filter((e) => e.kind === 'manual')
                  .map((e) => (
                    <Step key={e.id} entry={e} active={running} paused={paused} />
                  ))}
              </ol>
            )}
            {entries.some((e) => e.kind === 'subagent') && (
              <>
                <h4>{t('taskPlan.children')}</h4>
                <ul>
                  {entries
                    .filter((e) => e.kind === 'subagent')
                    .map((e) => (
                      <Step key={e.id} entry={e} active={false} />
                    ))}
                </ul>
              </>
            )}
          </TraceCollapsibleContent>
        </TraceCollapsible>
      </Trace>
      <span className="sr-only" aria-live="polite" aria-atomic="true">
        {spoken}
      </span>
    </section>
  )
}
