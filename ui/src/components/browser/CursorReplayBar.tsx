// ADE-CORE-P2 Wave P2-B: 20Hz Sparse Cursor Replay Bar + Semantic Keyframes (0 FFmpeg / 0 WebRTC).
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Pause, Play, Sparkles } from 'lucide-react'
import { useAppStore } from '@/store'
import {
  CURSOR_SAMPLE_INTERVAL_MS,
  EMPTY_CURSOR_SAMPLES,
  EMPTY_SEMANTIC_KEYFRAMES,
} from '@/stores/visualOverlaySlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'

export interface CursorReplayBarProps {
  activeIndex: number
  onActiveIndexChange: (index: number) => void
}

export function CursorReplayBar({
  activeIndex,
  onActiveIndexChange,
}: CursorReplayBarProps) {
  const { t } = useTranslation()
  const samples = useAppStore((s) => s.cursorSamples ?? EMPTY_CURSOR_SAMPLES)
  const keyframes = useAppStore((s) => s.cursorKeyframes ?? EMPTY_SEMANTIC_KEYFRAMES)
  const [playing, setPlaying] = useState(false)

  useEffect(() => {
    if (!playing || samples.length <= 1) return
    const id = setInterval(() => {
      onActiveIndexChange((activeIndex + 1) % samples.length)
    }, CURSOR_SAMPLE_INTERVAL_MS)
    return () => clearInterval(id)
  }, [playing, activeIndex, samples.length, onActiveIndexChange])

  if (samples.length === 0) return null
  const clampedIdx = Math.max(0, Math.min(samples.length - 1, activeIndex))
  const current = samples[clampedIdx]

  return (
    <div
      data-slot="cursor-replay-bar"
      className="flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-2.5 shadow-[var(--shadow-card)]"
    >
      <div className="flex items-center gap-2">
        <Button
          size="xs"
          variant="default"
          data-cursor-replay-toggle
          onClick={() => setPlaying((p) => !p)}
        >
          {playing ? <Pause className="size-3" /> : <Play className="size-3" />}
          {playing ? t('p2b.replayPause') : t('p2b.replayPlay')}
        </Button>

        <input
          type="range"
          min={0}
          max={Math.max(0, samples.length - 1)}
          value={clampedIdx}
          aria-label={t('p2b.replayScrubber')}
          data-cursor-replay-scrubber
          onChange={(e) => {
            setPlaying(false)
            onActiveIndexChange(Number(e.target.value) || 0)
          }}
          className="h-1.5 flex-1 cursor-pointer accent-[var(--accent)]"
        />

        <span
          data-cursor-replay-time
          className="font-mono text-[11.5px] text-ink-2 tabular-nums"
        >
          {(current.t_ms / 1000).toFixed(2)}s · ({current.x_permille}, {current.y_permille})
        </span>
      </div>

      {keyframes.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5" data-cursor-keyframes-list>
          {keyframes.map((kf, idx) => (
            <button
              key={`${kf.asset_ref}-${idx}`}
              type="button"
              data-cursor-keyframe-idx={idx}
              onClick={() => {
                setPlaying(false)
                const matchIdx = samples.findIndex((s) => s.t_ms >= kf.t_ms)
                onActiveIndexChange(matchIdx >= 0 ? matchIdx : samples.length - 1)
              }}
              className="hx-focus cursor-pointer rounded-full"
            >
              <Badge variant="neutral">
                <Sparkles className="size-3" />
                <span>{t(`p2b.keyframeReason.${kf.reason}`)}</span>
                <span className="font-mono tabular-nums">{(kf.t_ms / 1000).toFixed(1)}s</span>
              </Badge>
            </button>
          ))}
        </div>
      )}
    </div>
  )
}
