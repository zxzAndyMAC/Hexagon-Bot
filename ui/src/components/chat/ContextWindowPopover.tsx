// D32 + D35 + D37 Compact SVG Context Ring Gauge + Interactive Popover + 1-click /compact.
// Color thresholds (D37): <80% neutral `var(--ink-2)`, 80-94% `var(--orange)`, >=95% `var(--red)`.
// Never fabricates fake context % when daemon has not emitted context_usage!
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Minimize2, X } from 'lucide-react'
import type { ContextUsage } from '@hexagon/protocol-ts'
import { Button } from '@/components/ui/button'

export function ContextRingTrigger({
  usage,
  onCompact,
}: {
  usage?: ContextUsage | null
  onCompact: () => Promise<boolean>
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [compacting, setCompacting] = useState(false)
  const wrapRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false)
    }
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) setOpen(false)
    }
    window.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [open])

  const hasSample = Boolean(usage && usage.window_tokens > 0)
  const pct = hasSample
    ? Math.min(100, Math.max(0, Math.round((usage!.used_tokens / usage!.window_tokens) * 100)))
    : 0
  const strokeColor =
    pct >= 95 ? 'var(--red)' : pct >= 80 ? 'var(--orange)' : 'var(--ink-2)'

  const radius = 8
  const circumference = 2 * Math.PI * radius
  const dashOffset = circumference * (1 - pct / 100)

  const handleCompact = async () => {
    setCompacting(true)
    try {
      await onCompact()
      setOpen(false)
    } finally {
      setCompacting(false)
    }
  }

  return (
    <div ref={wrapRef} className="relative inline-flex items-center gap-0.5">
      <button
        type="button"
        data-context-ring-trigger
        aria-label={t('contextWindow.title')}
        title={
          hasSample
            ? `${t('contextWindow.title')} (${pct}%)`
            : t('contextWindow.awaitingSample')
        }
        onClick={() => setOpen((v) => !v)}
        className="hx-focus inline-flex size-[26px] cursor-pointer items-center justify-center rounded-[7px] text-ink-2 transition-colors hover:bg-hover hover:text-ink"
      >
        <svg width="20" height="20" viewBox="0 0 22 22" aria-hidden="true">
          <circle cx="11" cy="11" r={radius} fill="none" stroke="var(--line-strong)" strokeWidth="2.2" />
          {hasSample && (
            <circle
              cx="11"
              cy="11"
              r={radius}
              fill="none"
              stroke={strokeColor}
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeDasharray={circumference}
              strokeDashoffset={dashOffset}
              transform="rotate(-90 11 11)"
            />
          )}
        </svg>
      </button>

      <button
        type="button"
        data-compact-context-btn
        aria-label={t('contextWindow.compactAction')}
        title={t('contextWindow.compactTooltip')}
        disabled={compacting}
        onClick={() => void handleCompact()}
        className="hx-focus inline-flex size-[26px] cursor-pointer items-center justify-center rounded-[7px] text-ink-2 transition-colors hover:bg-hover hover:text-ink disabled:opacity-45"
      >
        <Minimize2 className="size-3.5" />
      </button>

      {open && (
        <div
          role="dialog"
          aria-label={t('contextWindow.title')}
          data-slot="context-window-popover"
          className="hx-reveal absolute right-0 bottom-[calc(100%+10px)] z-50 w-[300px] max-w-[calc(100vw-24px)] rounded-[var(--r-panel)] bg-surface p-3.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
        >
          <div className="mb-2 flex items-center justify-between">
            <span className="text-[12.5px] font-semibold text-ink">{t('contextWindow.title')}</span>
            <button
              type="button"
              aria-label={t('common.close')}
              onClick={() => setOpen(false)}
              className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
            >
              <X className="size-3.5" />
            </button>
          </div>

          {hasSample ? (
            <>
              <div className="mb-1.5 flex items-center justify-between font-mono text-[11px] tabular-nums text-ink-2">
                <span>
                  {usage!.used_tokens.toLocaleString()} / {usage!.window_tokens.toLocaleString()} tok
                </span>
                <span className="font-semibold text-ink">{pct}%</span>
              </div>
              <div className="h-2 w-full overflow-hidden rounded-full bg-canvas">
                <div
                  className="h-full rounded-full transition-all"
                  style={{ width: `${pct}%`, background: strokeColor }}
                />
              </div>
            </>
          ) : (
            <p className="rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-3">
              {t('contextWindow.awaitingSample')}
            </p>
          )}

          <div className="mt-3 flex justify-end">
            <Button size="xs" variant="default" loading={compacting} onClick={() => void handleCompact()}>
              <Minimize2 className="size-3" />
              {t('contextWindow.compactAction')}
            </Button>
          </div>
        </div>
      )}
    </div>
  )
}
