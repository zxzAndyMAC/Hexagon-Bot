// §1.1 Restrained ThinkingBlock (Codex/Claude Desktop aesthetic + prefers-reduced-motion safe).
// - 26px trigger row, 12px PixelGrid live -> static 13px Sparkles on completion
// - Neutral .hx-thinking-shimmer while live === true
// - Live tabular-nums elapsed timer with deterministic setInterval cleanup
// - 180ms CSS Grid height transition (hx-thinking-grid) + auto-collapse on completion unless user toggled open
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ChevronRight, Sparkles } from 'lucide-react'
import { PixelGrid } from '@/components/ui/spinner'

export function ThinkingBlock({
  summary,
  durationMs,
  tokPerSec,
  live = false,
}: {
  summary: string
  durationMs: number
  tokPerSec?: number | null
  live?: boolean
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(Boolean(live))
  const userToggledRef = useRef(false)
  const prevLiveRef = useRef(Boolean(live))
  const durationMsRef = useRef(durationMs)
  durationMsRef.current = durationMs
  const [liveElapsedMs, setLiveElapsedMs] = useState(durationMs)

  // Live tabular-nums elapsed timer while streaming; depends ONLY on [live] so durationMs prop updates
  // never tear down and recreate the interval mid-stream.
  useEffect(() => {
    if (!live) return
    const startedAt = Date.now() - Math.max(0, durationMsRef.current)
    const tick = () => setLiveElapsedMs(Math.max(0, Date.now() - startedAt))
    tick()
    const timer = window.setInterval(tick, 100)
    return () => window.clearInterval(timer)
  }, [live])

  // Auto-collapse smoothly upon completion if the user did not manually toggle open.
  useEffect(() => {
    if (prevLiveRef.current && !live && !userToggledRef.current) {
      setOpen(false)
    }
    prevLiveRef.current = Boolean(live)
  }, [live])

  const shownMs = live ? Math.max(durationMs, liveElapsedMs) : durationMs
  const sec = (shownMs / 1000).toFixed(1)

  const handleToggle = () => {
    userToggledRef.current = true
    setOpen((v) => !v)
  }

  return (
    <div className="my-1.5" data-slot="reasoning-fold" data-thinking-live={live ? 'true' : 'false'}>
      <button
        type="button"
        aria-expanded={open}
        data-thinking-trigger
        onClick={handleToggle}
        className="hx-focus inline-flex h-[26px] cursor-pointer items-center gap-1.5 rounded-[var(--r-xs)] px-2 text-[12.5px] font-medium text-ink-2 transition-colors hover:bg-hover hover:text-ink"
      >
        {live ? (
          <span className="inline-flex size-3 items-center justify-center text-ink-2" aria-hidden="true">
            <PixelGrid />
          </span>
        ) : (
          <Sparkles className="size-[13px] shrink-0 text-ink-3" aria-hidden="true" />
        )}
        <span className={live ? 'hx-thinking-shimmer' : 'text-ink-2'} data-thinking-label>
          {live ? t('chat.reasoningLive') : t('chat.reasoningTitle')}
        </span>
        <span className="font-mono text-[11.5px] text-ink-3 tabular-nums" data-thinking-timer>
          {sec}s
        </span>
        {tokPerSec != null && (
          <span className="font-mono text-[11.5px] text-ink-3 tabular-nums">
            · {tokPerSec.toFixed(1)} tok/s
          </span>
        )}
        <ChevronRight
          className={`size-3 shrink-0 text-ink-3 transition-transform duration-150 ease-[var(--ease)] ${
            open ? 'rotate-90' : ''
          }`}
          aria-hidden="true"
        />
      </button>

      <div className="hx-thinking-grid" data-open={open ? 'true' : 'false'}>
        <div>
          <div
            data-reasoning-body
            aria-hidden={!open}
            className="mt-1 ml-2.5 border-l-2 border-l-[var(--line-strong)] py-1 pl-3 text-[12.5px] leading-[1.6] text-ink-2 whitespace-pre-wrap"
          >
            {summary}
          </div>
        </div>
      </div>
    </div>
  )
}
