// Wave 3.5 Read-Only Project PreStudy Progress Card (<= 220L).
// Covers Boundary #6: running progress (<= 15s / 16K tokens), unauthorized scope re-auth/skip,
// empty workspace fast finish, and truncated partial-summary notice.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { FolderLock, ShieldCheck, SkipForward, X } from 'lucide-react'
import { HIRING_PRESTUDY_TIMEOUT_SECS, type PreStudyStatus } from '@hexagon/protocol-ts'
import { Button } from '@/components/ui/button'
import { Spinner } from '@/components/ui/spinner'

export interface PreStudyCardProps {
  status: PreStudyStatus
  stepLabel: string | null
  summary: string | null
  busy: boolean
  onSkip: () => void
  onCancel: () => void
  onReauthorize: () => void
  onProceed?: () => void
}

export function PreStudyCard({
  status,
  stepLabel,
  summary,
  busy,
  onSkip,
  onCancel,
  onReauthorize,
  onProceed,
}: PreStudyCardProps) {
  const { t } = useTranslation()
  const [elapsedMs, setElapsedMs] = useState(
    status.kind === 'running' ? status.elapsed_ms : 0,
  )

  useEffect(() => {
    if (status.kind !== 'running') return
    const timer = window.setInterval(() => {
      setElapsedMs((prev) => Math.min(HIRING_PRESTUDY_TIMEOUT_SECS * 1000, prev + 250))
    }, 250)
    return () => window.clearInterval(timer)
  }, [status.kind])

  const displaySec = (Math.max(elapsedMs, status.kind === 'running' ? status.elapsed_ms : 0) / 1000).toFixed(1)
  const pct =
    status.kind === 'running'
      ? Math.min(95, Math.max(12, Math.round((Number(displaySec) / HIRING_PRESTUDY_TIMEOUT_SECS) * 100)))
      : 100

  if (status.kind === 'unauthorized') {
    return (
      <section
        data-slot="hiring-prestudy-card"
        data-prestudy-kind="unauthorized"
        className="mx-auto flex w-full max-w-[560px] flex-col gap-3 rounded-[var(--r-card)] border-l-2 border-l-[var(--orange)] bg-surface p-4 shadow-[var(--shadow-card)] ring-1 ring-line-soft"
      >
        <div className="flex items-start gap-2.5">
          <FolderLock className="mt-0.5 size-4 shrink-0 text-orange-ink" aria-hidden="true" />
          <div className="min-w-0 flex-1">
            <h2 className="text-[13.5px] font-semibold text-ink">{t('hiring.prestudyUnauthorizedTitle')}</h2>
            <p className="mt-0.5 text-[12px] text-ink-2">{t('hiring.prestudyUnauthorizedDesc')}</p>
          </div>
        </div>
        <div className="flex flex-wrap items-center justify-end gap-2">
          <Button size="xs" variant="ghost" disabled={busy} data-prestudy-cancel-btn onClick={onCancel}>
            {t('common.cancel')}
          </Button>
          <Button size="xs" variant="default" disabled={busy} data-prestudy-skip-btn onClick={onSkip}>
            <SkipForward className="size-3" />
            <span>{t('hiring.prestudySkipBtn')}</span>
          </Button>
          <Button size="xs" variant="ink" disabled={busy} data-prestudy-reauth-btn onClick={onReauthorize}>
            {t('hiring.prestudyReauthBtn')}
          </Button>
        </div>
      </section>
    )
  }

  return (
    <section
      data-slot="hiring-prestudy-card"
      data-prestudy-kind={status.kind}
      className="mx-auto flex w-full max-w-[560px] flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)] ring-1 ring-line-soft"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          {status.kind === 'running' ? <Spinner size={12} /> : <ShieldCheck className="size-3.5 text-ink-2" />}
          <span
            className={[
              'min-w-0 truncate text-[13px] font-medium text-ink',
              status.kind === 'running' ? 'hx-thinking-shimmer' : '',
            ].join(' ')}
          >
            {status.kind === 'truncated'
              ? t('hiring.prestudyTruncatedTitle')
              : status.kind === 'empty_workspace'
                ? t('hiring.prestudyEmptyTitle')
                : t('hiring.prestudyRunningTitle')}
          </span>
        </div>
        <span className="shrink-0 font-mono text-[11.5px] text-ink-3 tabular-nums">
          {displaySec}s / {HIRING_PRESTUDY_TIMEOUT_SECS}s
        </span>
      </div>

      <div className="h-[3px] w-full overflow-hidden rounded-full bg-hover-2">
        <div className="h-full rounded-full bg-ink/75 transition-all" style={{ width: `${pct}%` }} />
      </div>

      <p className="truncate font-mono text-[11.5px] text-ink-2" data-prestudy-step>
        {status.kind === 'truncated'
          ? t('hiring.prestudyTruncatedDesc', { scanned: status.scanned, total: status.total_seen })
          : status.kind === 'empty_workspace'
            ? t('hiring.prestudyEmptyDesc')
            : stepLabel ?? summary ?? t('hiring.prestudyInitialStep')}
      </p>

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line-soft/70 pt-2.5">
        <span className="text-[11.5px] text-ink-3">{t('hiring.prestudyReadOnlyNotice')}</span>
        <div className="flex shrink-0 items-center gap-1.5">
          {onProceed && (status.kind === 'truncated' || status.kind === 'empty_workspace') ? (
            <Button size="xs" variant="ink" data-prestudy-proceed-btn onClick={onProceed}>
              {t('hiring.enterInterviewBtn')}
            </Button>
          ) : (
            <>
              <Button size="xs" variant="ghost" disabled={busy} data-prestudy-skip-btn onClick={onSkip}>
                <SkipForward className="size-3" />
                <span>{t('hiring.prestudySkipBtn')}</span>
              </Button>
              <Button size="xs" variant="ghost" disabled={busy} data-prestudy-cancel-btn onClick={onCancel}>
                <X className="size-3" />
                <span>{t('common.cancel')}</span>
              </Button>
            </>
          )}
        </div>
      </div>
    </section>
  )
}
