// Wave 3.4B Sanitized SVG Artifact Canvas (D42-2).
// Security invariants:
// - DOMPurify sanitizes SVG markup before creating an isolated Blob URL.
// - Always renders via `<img src={sanitizedBlobUrl}>` (ZERO host HTML injection).
// - Immediately calls `URL.revokeObjectURL` on content change or unmount.
// - Supports 25%-400% wheel/button zoom, drag pan, checkerboard toggle, and SVG/PNG export.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Download, Grid2X2, Maximize2, Minus, Plus } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { sanitizeSvgMarkup } from './artifactCsp'

const ZOOM_MIN = 25
const ZOOM_MAX = 400
const ZOOM_STEP = 25
const MAX_PNG_EXPORT_DIM = 4096

export interface ArtifactSvgCanvasProps {
  svg: string
  title: string
  onExportSvg?: (sanitizedSvg: string) => void
  onExportPng?: (pngBase64: string) => void
  onFallback?: (reason: string) => void
}

export function ArtifactSvgCanvas({
  svg,
  title,
  onExportSvg,
  onExportPng,
  onFallback,
}: ArtifactSvgCanvasProps) {
  const { t } = useTranslation()
  const sanitizedSvg = useMemo(() => sanitizeSvgMarkup(svg), [svg])
  const [blobUrl, setBlobUrl] = useState<string | null>(null)
  const [zoomPct, setZoomPct] = useState(100)
  const [pan, setPan] = useState({ x: 0, y: 0 })
  const [checkerboard, setCheckerboard] = useState(true)
  const [pngExportError, setPngExportError] = useState<string | null>(null)
  const dragOriginRef = useRef<{ x: number; y: number; panX: number; panY: number } | null>(null)
  const imgRef = useRef<HTMLImageElement | null>(null)

  // StrictMode-safe Blob lifecycle: allocate in useEffect and revoke on cleanup.
  useEffect(() => {
    let cancelled = false
    if (!sanitizedSvg) {
      queueMicrotask(() => {
        if (!cancelled) setBlobUrl(null)
      })
      onFallback?.(t('artifacts.fallbackSvgError'))
      return () => {
        cancelled = true
      }
    }
    const blob = new Blob([sanitizedSvg], { type: 'image/svg+xml;charset=utf-8' })
    const url = URL.createObjectURL(blob)
    queueMicrotask(() => {
      if (!cancelled) setBlobUrl(url)
    })
    return () => {
      cancelled = true
      URL.revokeObjectURL(url)
    }
  }, [sanitizedSvg, onFallback, t])

  const clampZoom = (next: number) => Math.max(ZOOM_MIN, Math.min(ZOOM_MAX, Math.round(next)))

  const handleWheel = (e: React.WheelEvent) => {
    if (!e.ctrlKey && !e.metaKey && Math.abs(e.deltaY) < 4) return
    e.preventDefault()
    const delta = e.deltaY < 0 ? ZOOM_STEP : -ZOOM_STEP
    setZoomPct((z) => clampZoom(z + delta))
  }

  const handlePointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0) return
    dragOriginRef.current = { x: e.clientX, y: e.clientY, panX: pan.x, panY: pan.y }
  }

  const handlePointerMove = (e: React.PointerEvent) => {
    const origin = dragOriginRef.current
    if (!origin) return
    setPan({ x: origin.panX + (e.clientX - origin.x), y: origin.panY + (e.clientY - origin.y) })
  }

  const handlePointerUp = () => {
    dragOriginRef.current = null
  }

  const handleExportPng = () => {
    if (!onExportPng || !imgRef.current) return
    setPngExportError(null)
    const img = imgRef.current
    const rawW = Math.max(1, img.naturalWidth || img.width || 800)
    const rawH = Math.max(1, img.naturalHeight || img.height || 600)
    const desiredW = rawW * 2
    const desiredH = rawH * 2
    const scale = Math.min(1, MAX_PNG_EXPORT_DIM / Math.max(desiredW, desiredH))
    const canvasW = Math.max(1, Math.min(MAX_PNG_EXPORT_DIM, Math.round(desiredW * scale)))
    const canvasH = Math.max(1, Math.min(MAX_PNG_EXPORT_DIM, Math.round(desiredH * scale)))
    const canvas = document.createElement('canvas')
    canvas.width = canvasW
    canvas.height = canvasH
    const ctx = canvas.getContext('2d')
    if (!ctx) {
      setPngExportError(t('artifacts.fallbackSvgError'))
      return
    }
    try {
      ctx.drawImage(img, 0, 0, canvasW, canvasH)
      const dataUrl = canvas.toDataURL('image/png')
      if (!dataUrl.startsWith('data:image/png;base64,')) {
        setPngExportError(t('artifacts.fallbackSvgError'))
        return
      }
      const base64 = dataUrl.slice('data:image/png;base64,'.length)
      if (!base64) {
        setPngExportError(t('artifacts.fallbackSvgError'))
        return
      }
      onExportPng(base64)
    } catch {
      setPngExportError(t('artifacts.fallbackSvgError'))
    }
  }

  return (
    <div data-slot="artifact-svg-canvas" className="flex h-full min-h-0 flex-col">
      {/* Compact SVG Zoom / Checkerboard / Export Subbar */}
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-1.5 border-b border-line-soft bg-inset/50 px-3 py-1">
        <div className="flex items-center gap-1">
          <button
            type="button"
            data-svg-zoom-out
            aria-label={t('artifacts.zoomOut')}
            title={t('artifacts.zoomOut')}
            onClick={() => setZoomPct((z) => clampZoom(z - ZOOM_STEP))}
            className="hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded-[6px] text-ink-2 hover:bg-hover hover:text-ink"
          >
            <Minus className="size-3" />
          </button>
          <span
            data-svg-zoom-pct
            className="min-w-[40px] text-center font-mono text-[11px] text-ink-2 tabular-nums"
          >
            {zoomPct}%
          </span>
          <button
            type="button"
            data-svg-zoom-in
            aria-label={t('artifacts.zoomIn')}
            title={t('artifacts.zoomIn')}
            onClick={() => setZoomPct((z) => clampZoom(z + ZOOM_STEP))}
            className="hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded-[6px] text-ink-2 hover:bg-hover hover:text-ink"
          >
            <Plus className="size-3" />
          </button>
          <button
            type="button"
            data-svg-zoom-fit
            onClick={() => {
              setZoomPct(100)
              setPan({ x: 0, y: 0 })
            }}
            className="hx-focus inline-flex h-6 cursor-pointer items-center gap-1 rounded-[6px] px-1.5 text-[11px] text-ink-2 hover:bg-hover hover:text-ink"
          >
            <Maximize2 className="size-3" />
            <span>{t('artifacts.zoomFit')}</span>
          </button>
        </div>

        <div className="flex items-center gap-1">
          <button
            type="button"
            data-svg-checkerboard-toggle
            aria-pressed={checkerboard}
            title={t('artifacts.toggleCheckerboard')}
            onClick={() => setCheckerboard((v) => !v)}
            className={[
              'hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded-[6px] transition-colors',
              checkerboard ? 'bg-hover-2 text-ink' : 'text-ink-3 hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            <Grid2X2 className="size-3" />
          </button>
          {onExportSvg && sanitizedSvg && (
            <Button
              size="xs"
              variant="ghost"
              data-svg-export-svg
              onClick={() => onExportSvg(sanitizedSvg)}
            >
              <Download className="size-3" />
              <span>SVG</span>
            </Button>
          )}
          {onExportPng && blobUrl && (
            <Button size="xs" variant="ghost" data-svg-export-png onClick={handleExportPng}>
              <Download className="size-3" />
              <span>PNG</span>
            </Button>
          )}
        </div>
      </div>

      {/* Interactive Pan/Zoom Canvas */}
      {pngExportError && (
        <div
          role="alert"
          data-svg-export-error
          className="shrink-0 border-b border-line-soft border-l-2 border-l-[var(--orange)] bg-inset px-3 py-1.5 text-[11.5px] text-ink"
        >
          {pngExportError}
        </div>
      )}
      <div
        data-slot="artifact-svg-stage"
        data-checkerboard={checkerboard ? 'true' : 'false'}
        onWheel={handleWheel}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerLeave={handlePointerUp}
        style={
          checkerboard
            ? {
                backgroundImage:
                  'linear-gradient(45deg, var(--inset) 25%, transparent 25%), linear-gradient(-45deg, var(--inset) 25%, transparent 25%), linear-gradient(45deg, transparent 75%, var(--inset) 75%), linear-gradient(-45deg, transparent 75%, var(--inset) 75%)',
                backgroundSize: '16px 16px',
                backgroundPosition: '0 0, 0 8px, 8px -8px, -8px 0px',
              }
            : undefined
        }
        className="relative flex min-h-0 flex-1 cursor-grab items-center justify-center overflow-hidden bg-surface active:cursor-grabbing"
      >
        {blobUrl && (
          <img
            ref={imgRef}
            data-slot="artifact-svg-img"
            src={blobUrl}
            alt={title}
            draggable={false}
            style={{
              transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoomPct / 100})`,
              transformOrigin: 'center center',
            }}
            className="max-h-full max-w-full select-none object-contain transition-transform duration-75"
          />
        )}
      </div>
    </div>
  )
}
