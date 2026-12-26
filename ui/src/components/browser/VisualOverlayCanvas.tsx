// ADE-CORE-P2 Wave P2-B: Trusted Frontend Visual Overlay Canvas (`<svg>` / `<canvas>`).
// Renders `#1..#8` multi-selected element highlight boxes, normalized `0..=1000` dual-channel
// brush strokes (freehand / rectangle / arrow / text), and spring-interpolated 20Hz cursor
// STRICTLY on Hexagon's trusted frontend overlay (zero DOM/script injection into web page).
// Enforces explicit human confirmation ("Send to Chat") with zero auto-send (`INV-P2-07`).
import { useState, type PointerEvent as ReactPointerEvent } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowRight, Eraser, MousePointerClick, Pencil, Send, Square, Type, Undo2 } from 'lucide-react'
import {
  MAX_BRUSH_COORD_PERMILLE,
  MAX_MULTI_SELECTED_ELEMENTS,
  type BrushPoint,
  type BrushStrokeKind,
  type FrameId,
  type SessionId,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  clampPermille,
  EMPTY_BRUSH_STROKES,
  EMPTY_CURSOR_SAMPLES,
  EMPTY_PICKED_ELEMENTS,
} from '@/stores/visualOverlaySlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'

type OverlayTool = 'select' | 'freehand' | 'rectangle' | 'arrow' | 'text'

export interface VisualOverlayCanvasProps {
  sessionId: SessionId | null
  frameId: FrameId | null
  viewportWidth: number
  viewportHeight: number
  replayCursorIndex?: number | null
  onSent?: () => void
}

export function VisualOverlayCanvas({
  sessionId,
  frameId,
  viewportWidth,
  viewportHeight,
  replayCursorIndex = null,
  onSent,
}: VisualOverlayCanvasProps) {
  const { t } = useTranslation()
  const pickedElements = useAppStore((s) => s.pickedElements ?? EMPTY_PICKED_ELEMENTS)
  const brushStrokes = useAppStore((s) => s.brushStrokes ?? EMPTY_BRUSH_STROKES)
  const cursorSamples = useAppStore((s) => s.cursorSamples ?? EMPTY_CURSOR_SAMPLES)
  const visualSubmitting = useAppStore((s) => s.visualSubmitting)
  const visualError = useAppStore((s) => s.visualError)
  const pickBrowserElement = useAppStore((s) => s.pickBrowserElement)
  const removePickedElement = useAppStore((s) => s.removePickedElement)
  const addBrushStroke = useAppStore((s) => s.addBrushStroke)
  const undoBrushStroke = useAppStore((s) => s.undoBrushStroke)
  const clearBrushStrokes = useAppStore((s) => s.clearBrushStrokes)
  const submitVisualAnnotationBundle = useAppStore((s) => s.submitVisualAnnotationBundle)

  const [tool, setTool] = useState<OverlayTool>('select')
  const [textLabel, setTextLabel] = useState('')
  const [draftPoints, setDraftPoints] = useState<BrushPoint[]>([])

  const vw = Math.max(1, viewportWidth)
  const vh = Math.max(1, viewportHeight)

  const toPermille = (e: ReactPointerEvent<SVGSVGElement>): BrushPoint => {
    const rect = e.currentTarget.getBoundingClientRect()
    const w = Math.max(1, rect.width)
    const h = Math.max(1, rect.height)
    return {
      x_permille: clampPermille(((e.clientX - rect.left) / w) * MAX_BRUSH_COORD_PERMILLE),
      y_permille: clampPermille(((e.clientY - rect.top) / h) * MAX_BRUSH_COORD_PERMILLE),
    }
  }

  const handlePointerDown = (e: ReactPointerEvent<SVGSVGElement>) => {
    if (!sessionId || !frameId) return
    const pt = toPermille(e)
    if (tool === 'select') {
      const cssX = Math.round((pt.x_permille / MAX_BRUSH_COORD_PERMILLE) * vw)
      const cssY = Math.round((pt.y_permille / MAX_BRUSH_COORD_PERMILLE) * vh)
      void pickBrowserElement(sessionId, frameId, { x: cssX, y: cssY, width: vw, height: vh })
      return
    }
    if (tool === 'text') {
      const label = textLabel.trim() || t('p2b.brushDefaultLabel')
      addBrushStroke({ kind: { kind: 'text', label }, points: [pt] }, { width: vw, height: vh })
      setTextLabel('')
      return
    }
    setDraftPoints([pt])
  }

  const handlePointerMove = (e: ReactPointerEvent<SVGSVGElement>) => {
    if (draftPoints.length === 0 || tool === 'select' || tool === 'text') return
    const pt = toPermille(e)
    if (tool === 'freehand') {
      setDraftPoints((prev) => [...prev, pt])
    } else {
      setDraftPoints((prev) => [prev[0], pt])
    }
  }

  const handlePointerUp = () => {
    if (draftPoints.length === 0 || tool === 'select' || tool === 'text') return
    const kind: BrushStrokeKind =
      tool === 'freehand'
        ? { kind: 'freehand' }
        : tool === 'rectangle'
          ? { kind: 'rectangle' }
          : { kind: 'arrow' }
    addBrushStroke({ kind, points: draftPoints }, { width: vw, height: vh })
    setDraftPoints([])
  }

  const activeCursor =
    replayCursorIndex != null && cursorSamples[replayCursorIndex]
      ? cursorSamples[replayCursorIndex]
      : cursorSamples[cursorSamples.length - 1] ?? null

  const handleHumanConfirmSend = async () => {
    if (!sessionId) return
    const ok = await submitVisualAnnotationBundle(sessionId, true)
    if (ok) onSent?.()
  }

  return (
    <div
      data-slot="visual-overlay-canvas"
      data-auto-send="false"
      className="flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-2.5 shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1" role="toolbar" aria-label={t('p2b.overlayToolbar')}>
          <Button
            size="xs"
            variant={tool === 'select' ? 'primary' : 'default'}
            data-overlay-tool="select"
            onClick={() => setTool('select')}
          >
            <MousePointerClick className="size-3" />
            {t('p2b.toolSelect')} ({pickedElements.length}/{MAX_MULTI_SELECTED_ELEMENTS})
          </Button>
          <Button
            size="xs"
            variant={tool === 'freehand' ? 'primary' : 'default'}
            data-overlay-tool="freehand"
            onClick={() => setTool('freehand')}
          >
            <Pencil className="size-3" />
            {t('p2b.toolFreehand')}
          </Button>
          <Button
            size="xs"
            variant={tool === 'rectangle' ? 'primary' : 'default'}
            data-overlay-tool="rectangle"
            onClick={() => setTool('rectangle')}
          >
            <Square className="size-3" />
            {t('p2b.toolRect')}
          </Button>
          <Button
            size="xs"
            variant={tool === 'arrow' ? 'primary' : 'default'}
            data-overlay-tool="arrow"
            onClick={() => setTool('arrow')}
          >
            <ArrowRight className="size-3" />
            {t('p2b.toolArrow')}
          </Button>
          <Button
            size="xs"
            variant={tool === 'text' ? 'primary' : 'default'}
            data-overlay-tool="text"
            onClick={() => setTool('text')}
          >
            <Type className="size-3" />
            {t('p2b.toolText')}
          </Button>
        </div>

        <div className="flex items-center gap-1.5">
          <Button
            size="xs"
            variant="ghost"
            disabled={brushStrokes.length === 0}
            data-overlay-undo-btn
            onClick={undoBrushStroke}
          >
            <Undo2 className="size-3" />
            {t('p2b.undoStroke')}
          </Button>
          <Button
            size="xs"
            variant="ghost"
            disabled={brushStrokes.length === 0}
            data-overlay-clear-btn
            onClick={clearBrushStrokes}
          >
            <Eraser className="size-3" />
            {t('p2b.clearStrokes')}
          </Button>
          <Button
            size="xs"
            variant="primary"
            loading={visualSubmitting}
            disabled={!sessionId || pickedElements.length === 0}
            data-visual-send-btn
            onClick={() => void handleHumanConfirmSend()}
          >
            <Send className="size-3" />
            {t('p2b.sendToChatConfirm')}
          </Button>
        </div>
      </div>

      {tool === 'text' && (
        <div className="flex items-center gap-2">
          <Input
            value={textLabel}
            onChange={(e) => setTextLabel(e.target.value)}
            placeholder={t('p2b.brushTextPlaceholder')}
            aria-label={t('p2b.brushTextPlaceholder')}
            className="h-7 text-[12px]"
          />
        </div>
      )}

      <div className="relative aspect-[16/9] w-full overflow-hidden rounded-[var(--r-sm)] bg-inset">
        <svg
          data-slot="visual-overlay-svg"
          viewBox={`0 0 ${MAX_BRUSH_COORD_PERMILLE} ${MAX_BRUSH_COORD_PERMILLE}`}
          preserveAspectRatio="none"
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          className="h-full w-full cursor-crosshair select-none"
        >
          {pickedElements.map((el, idx) => {
            const x = clampPermille(((el.bbox.x ?? 0) / vw) * MAX_BRUSH_COORD_PERMILLE)
            const y = clampPermille(((el.bbox.y ?? 0) / vh) * MAX_BRUSH_COORD_PERMILLE)
            const w = clampPermille(((el.bbox.width ?? 0) / vw) * MAX_BRUSH_COORD_PERMILLE)
            const h = clampPermille(((el.bbox.height ?? 0) / vh) * MAX_BRUSH_COORD_PERMILLE)
            return (
              <g key={`el-${idx}-${el.css_selector}`} data-picked-element-box={idx + 1}>
                <rect
                  x={x}
                  y={y}
                  width={Math.max(20, w)}
                  height={Math.max(20, h)}
                  fill="none"
                  stroke="var(--accent)"
                  strokeWidth={6}
                  rx={8}
                />
                <rect x={x} y={Math.max(0, y - 28)} width={44} height={26} rx={6} fill="var(--accent)" />
                <text x={x + 8} y={Math.max(18, y - 9)} fill="white" fontSize={18} fontWeight={600}>
                  #{idx + 1}
                </text>
              </g>
            )
          })}

          {brushStrokes.map((stroke, idx) => {
            const pts = stroke.points ?? []
            if (pts.length === 0) return null
            if (stroke.kind.kind === 'rectangle' && pts.length >= 2) {
              const p0 = pts[0]
              const p1 = pts[pts.length - 1]
              return (
                <rect
                  key={`stroke-${idx}`}
                  data-brush-stroke-idx={idx}
                  x={Math.min(p0.x_permille, p1.x_permille)}
                  y={Math.min(p0.y_permille, p1.y_permille)}
                  width={Math.abs(p1.x_permille - p0.x_permille)}
                  height={Math.abs(p1.y_permille - p0.y_permille)}
                  fill="none"
                  stroke="var(--orange)"
                  strokeWidth={6}
                />
              )
            }
            if (stroke.kind.kind === 'arrow' && pts.length >= 2) {
              const p0 = pts[0]
              const p1 = pts[pts.length - 1]
              return (
                <line
                  key={`stroke-${idx}`}
                  data-brush-stroke-idx={idx}
                  x1={p0.x_permille}
                  y1={p0.y_permille}
                  x2={p1.x_permille}
                  y2={p1.y_permille}
                  stroke="var(--orange)"
                  strokeWidth={6}
                  strokeLinecap="round"
                />
              )
            }
            if (stroke.kind.kind === 'text') {
              return (
                <text
                  key={`stroke-${idx}`}
                  data-brush-stroke-idx={idx}
                  x={pts[0].x_permille}
                  y={pts[0].y_permille}
                  fill="var(--red-ink)"
                  fontSize={22}
                  fontWeight={600}
                >
                  {stroke.kind.label}
                </text>
              )
            }
            const poly = pts.map((p) => `${p.x_permille},${p.y_permille}`).join(' ')
            return (
              <polyline
                key={`stroke-${idx}`}
                data-brush-stroke-idx={idx}
                points={poly}
                fill="none"
                stroke="var(--orange)"
                strokeWidth={6}
                strokeLinecap="round"
                strokeLinejoin="round"
              />
            )
          })}

          {activeCursor && (
            <circle
              data-slot="replay-cursor-dot"
              cx={activeCursor.x_permille}
              cy={activeCursor.y_permille}
              r={12}
              fill="var(--red)"
              stroke="white"
              strokeWidth={4}
            />
          )}
        </svg>
      </div>

      {pickedElements.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5" data-picked-elements-chips>
          {pickedElements.map((el, idx) => (
            <Badge key={`${el.css_selector}-${idx}`} variant="info">
              <span>#{idx + 1}</span>
              <span className="max-w-[160px] truncate font-mono">{el.css_selector}</span>
              <button
                type="button"
                aria-label={t('p2b.removePickedElement', { index: idx + 1 })}
                onClick={() => removePickedElement(idx)}
                className="ml-0.5 cursor-pointer text-ink-2 hover:text-ink"
              >
                ×
              </button>
            </Badge>
          ))}
        </div>
      )}

      <p className="text-[11px] text-ink-3" data-visual-human-confirm-hint>
        {t('p2b.humanConfirmHint')}
      </p>

      {visualError && (
        <p role="alert" className="text-[11.5px] text-red-ink" data-visual-overlay-error>
          {visualError.message}
        </p>
      )}
    </div>
  )
}
