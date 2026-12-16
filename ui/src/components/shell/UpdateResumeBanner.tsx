// Wave 3.4A State 6: Post-Restart 34px Recovery Banner (safe 5s auto-fade vs Fail-Closed pinned).
import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowRight, Check, X } from 'lucide-react'
import { useAppStore } from '@/store'

const SAFE_RESUME_AUTO_FADE_MS = 5_000

export function UpdateResumeBanner() {
  const { t } = useTranslation()
  const banner = useAppStore((s) => s.resumeBanner)
  const dismissResumeBanner = useAppStore((s) => s.dismissResumeBanner)
  const inspectFailClosedRecovery = useAppStore((s) => s.inspectFailClosedRecovery)

  const visible = Boolean(banner && !banner.dismissed)
  const isFailClosed = Boolean(banner && banner.failClosedCount > 0)

  useEffect(() => {
    if (!visible || isFailClosed) return
    const timer = setTimeout(() => {
      dismissResumeBanner()
    }, SAFE_RESUME_AUTO_FADE_MS)
    return () => clearTimeout(timer)
  }, [visible, isFailClosed, dismissResumeBanner])

  if (!banner || banner.dismissed) return null

  return (
    <div
      role="status"
      aria-live="polite"
      data-slot="update-resume-banner"
      data-resume-mode={isFailClosed ? 'fail-closed' : 'safe'}
      className={[
        'flex h-[34px] shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-inset px-4 text-[12px] text-ink',
        isFailClosed ? 'border-l-2 border-l-[var(--orange)]' : '',
      ].join(' ')}
    >
      <div className="flex min-w-0 flex-1 items-center gap-2">
        {isFailClosed ? (
          <span className="size-1.5 shrink-0 rounded-full bg-orange" aria-hidden="true" />
        ) : (
          <Check className="size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
        )}
        <span className="min-w-0 truncate text-ink-2">
          {isFailClosed
            ? t('updates.resumeBannerFailClosed', { count: banner.failClosedCount })
            : t('updates.resumeBannerSafe', {
                version: banner.version,
                count: banner.restoredSessionCount,
              })}
        </span>
      </div>

      <div className="flex shrink-0 items-center gap-2">
        {isFailClosed && (
          <button
            type="button"
            data-resume-inspect-btn
            onClick={inspectFailClosedRecovery}
            className="hx-focus inline-flex shrink-0 cursor-pointer items-center gap-1 text-[11.5px] font-medium text-accent-ink hover:underline"
          >
            <span className="truncate">{t('updates.inspectNow')}</span>
            <ArrowRight className="size-3 shrink-0" aria-hidden="true" />
          </button>
        )}
        <button
          type="button"
          data-resume-dismiss-btn
          aria-label={t('common.close')}
          title={t('common.close')}
          onClick={dismissResumeBanner}
          className="hx-focus inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-ink"
        >
          <X className="size-3" />
        </button>
      </div>
    </div>
  )
}
