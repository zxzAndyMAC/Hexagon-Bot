// ADE-CORE-P2 Wave P2-B + V43-TRACK-C: 20Hz Sparse Cursor Replay Bar + Semantic Keyframes (0 FFmpeg / 0 WebRTC).
import { useEffect, useRef, useState } from 'react'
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
  const activeIndexRef = useRef(activeIndex)
  const onActiveIndexChangeRef = useRef(onActiveIndexChange)

  useEffect(() => {
    activeIndexRef.current = activeIndex
  }, [activeIndex])

  useEffect(() => {
    onActiveIndexChangeRef.current = onActiveIndexChange
  }, [onActiveIndexChange])

  // Keep 20Hz interval stable without tearing down/resetting on every activeIndex tick (INV-V43-09).
  useEffect(() => {
    if (!playing || samples.length <= 1) return
    const id = setInterval(() => {
      const next = (activeIndexRef.current + 1) % samples.length
      activeIndexRef.current = next
      onActiveIndexChangeRef.current(next)
    }, CURSOR_SAMPLE_INTERVAL_MS)
    return () => clearInterval(id)
  }, [playing, samples.length])

  if (samples.length === 0) return null
  const clampedIdx = Math.max(0, Math.min(samples.length - 1, activeIndex))
  const current = samples[clampedIdx]
  const canPlay = samples.length > 1
  const isPlaying = playing && canPlay

  const findNearestSampleIndex = (targetMs: number): number => {
    let bestIdx = 0
    let bestDist = Number.POSITIVE_INFINITY
    for (let i = 0; i < samples.length; i += 1) {
      const dist = Math.abs(samples[i].t_ms - targetMs)
      if (dist < bestDist) {
        bestDist = dist
        bestIdx = i
      }
    }
    return bestIdx
  }

  return (
    <div
      data-slot="cursor-replay-bar"
      className="flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-2.5 shadow-[var(--shadow-card)]"
    >
      <div className="flex min-w-0 items-center gap-2">
        <Button
          size="xs"
          variant="default"
          disabled={!canPlay}
          data-cursor-replay-toggle
          className="shrink-0"
          onClick={() => {
            if (!canPlay) return
            setPlaying((p) => !p)
          }}
        >
          {isPlaying ? <Pause className="size-3" /> : <Play className="size-3" />}
          {isPlaying ? t('p2b.replayPause') : t('p2b.replayPlay')}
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
          className="h-1.5 min-w-[64px] flex-1 cursor-pointer accent-[var(--accent)]"
        />

        <span
          data-cursor-replay-time
          className="shrink-0 whitespace-nowrap font-mono text-[11.5px] text-ink-2 tabular-nums"
        >
          {(current.t_ms / 1000).toFixed(2)}s · ({current.x_permille}, {current.y_permille})
        </span>
      </div>

      {keyframes.length > 0 && (
        <div className="flex items-center gap-1.5 overflow-x-auto whitespace-nowrap pb-0.5" data-cursor-keyframes-list>
          {keyframes.map((kf, idx) => (
            <button
              key={`${kf.asset_ref}-${idx}`}
              type="button"
              data-cursor-keyframe-idx={idx}
              onClick={() => {
                setPlaying(false)
                onActiveIndexChange(findNearestSampleIndex(kf.t_ms))
              }}
              className="hx-focus shrink-0 cursor-pointer rounded-full"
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
