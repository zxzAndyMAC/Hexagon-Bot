// ADE-CORE-P2 Wave P2-B: Trusted Frontend Visual Overlay Canvas (`<svg>` / `<canvas>`).
// Renders `#1..#8` multi-selected element highlight boxes, normalized `0..=1000` dual-channel
// brush strokes (freehand / rectangle / arrow / text), and spring-interpolated 20Hz cursor
// STRICTLY on Hexagon's trusted frontend overlay (zero DOM/script injection into web page).
// Enforces explicit human confirmation ("Send to Chat") with zero auto-send (`INV-P2-07`).
import { useRef, useState, type PointerEvent as ReactPointerEvent } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowRight, Eraser, MousePointerClick, Pencil, Send, Square, Type, Undo2 } from 'lucide-react'
import {
  MAX_BRUSH_COORD_PERMILLE,
  MAX_MULTI_SELECTED_ELEMENTS,
  isValidSha256Hex,
  type BrushPoint,
  type BrushStrokeKind,
  type FrameId,
  type SessionId,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  clampOverlayPickCoord,
  clampPermille,
  EMPTY_BRUSH_STROKES,
  EMPTY_CURSOR_SAMPLES,
  EMPTY_PICKED_ELEMENTS,
} from '@/stores/visualOverlaySlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ExpandableIconButton } from '@/components/ui/expandable-icon-button'
import { Input } from '@/components/ui/input'

export type OverlayTool = 'select' | 'freehand' | 'rectangle' | 'arrow' | 'text'

export interface VisualOverlaySvgLayerProps {
  sessionId: SessionId | null
  frameId: FrameId | null
  viewportWidth: number
  viewportHeight: number
  tool: OverlayTool
  textLabel: string
  onTextLabelConsumed?: () => void
  replayCursorIndex?: number | null
  className?: string
}

export function VisualOverlaySvgLayer({
  sessionId,
  frameId,
  viewportWidth,
  viewportHeight,
  tool,
  textLabel,
  onTextLabelConsumed,
  replayCursorIndex = null,
  className = 'h-full w-full cursor-crosshair select-none touch-none',
}: VisualOverlaySvgLayerProps) {
  const { t } = useTranslation()
  const pickedElements = useAppStore((s) => s.pickedElements ?? EMPTY_PICKED_ELEMENTS)
  const brushStrokes = useAppStore((s) => s.brushStrokes ?? EMPTY_BRUSH_STROKES)
  const brushScreenshotRef = useAppStore((s) => s.brushScreenshotRef)
  const cursorSamples = useAppStore((s) => s.cursorSamples ?? EMPTY_CURSOR_SAMPLES)
  const pickBrowserElement = useAppStore((s) => s.pickBrowserElement)
  const addBrushStroke = useAppStore((s) => s.addBrushStroke)
  const recordCursorSample = useAppStore((s) => s.recordCursorSample)
  const recordCursorKeyframe = useAppStore((s) => s.recordCursorKeyframe)

  const [draftPoints, setDraftPoints] = useState<BrushPoint[]>([])
  const draftPointsRef = useRef<BrushPoint[]>([])
  const activePointerIdRef = useRef<number | null>(null)
  const traceOriginMsRef = useRef<number | null>(null)

  const vw = Math.max(1, viewportWidth)
  const vh = Math.max(1, viewportHeight)
  const svgClassName = className.includes('touch-none') ? className : `${className} touch-none`

  const clearDraft = () => {
    draftPointsRef.current = []
    activePointerIdRef.current = null
    setDraftPoints([])
  }

  const commitDraftStroke = (points: BrushPoint[]) => {
    if (points.length < 2 || tool === 'select' || tool === 'text') return
    const kind: BrushStrokeKind =
      tool === 'freehand'
        ? { kind: 'freehand' }
        : tool === 'rectangle'
          ? { kind: 'rectangle' }
          : { kind: 'arrow' }
    addBrushStroke({ kind, points }, { width: vw, height: vh })
  }

  const toPermille = (e: ReactPointerEvent<SVGSVGElement>): BrushPoint => {
    const rect = e.currentTarget.getBoundingClientRect()
    const w = Math.max(1, rect.width)
    const h = Math.max(1, rect.height)
    return {
      x_permille: clampPermille(((e.clientX - rect.left) / w) * MAX_BRUSH_COORD_PERMILLE),
      y_permille: clampPermille(((e.clientY - rect.top) / h) * MAX_BRUSH_COORD_PERMILLE),
    }
  }

  const recordTraceSample = (pt: BrushPoint, kind: 'move' | 'click', opts?: { forceKeyframe?: boolean }) => {
    const now = Date.now()
    if (cursorSamples.length === 0 || traceOriginMsRef.current === null) {
      traceOriginMsRef.current = now
    }
    const tMs = Math.max(0, now - traceOriginMsRef.current)
    const targetRef =
      pickedElements.length > 0 ? Math.min(pickedElements.length, MAX_MULTI_SELECTED_ELEMENTS) : undefined
    recordCursorSample({
      t_ms: tMs,
      x_permille: pt.x_permille,
      y_permille: pt.y_permille,
      kind,
      ...(targetRef !== undefined ? { target_ref_idx: targetRef } : {}),
    })
    if (
      (kind === 'click' || opts?.forceKeyframe) &&
      brushScreenshotRef &&
      isValidSha256Hex(brushScreenshotRef)
    ) {
      recordCursorKeyframe({ t_ms: tMs, reason: 'click', asset_ref: brushScreenshotRef })
    }
  }

  const handlePointerDown = (e: ReactPointerEvent<SVGSVGElement>) => {
    if (!sessionId || !frameId) return
    const pt = toPermille(e)
    recordTraceSample(pt, 'click')
    if (tool === 'select') {
      const cssX = clampOverlayPickCoord(pt.x_permille, vw)
      const cssY = clampOverlayPickCoord(pt.y_permille, vh)
      void pickBrowserElement(sessionId, frameId, { x: cssX, y: cssY, width: vw, height: vh })
      return
    }
    if (tool === 'text') {
      const label = textLabel.trim() || t('p2b.brushDefaultLabel')
      addBrushStroke({ kind: { kind: 'text', label }, points: [pt] }, { width: vw, height: vh })
      onTextLabelConsumed?.()
      return
    }
    try {
      e.currentTarget.setPointerCapture?.(e.pointerId)
    } catch {
      // Synthetic pointer events in test DOMs may omit an active pointer capture target.
    }
    activePointerIdRef.current = e.pointerId
    draftPointsRef.current = [pt]
    setDraftPoints([pt])
  }

  const handlePointerMove = (e: ReactPointerEvent<SVGSVGElement>) => {
    const pt = toPermille(e)
    if (sessionId && frameId) {
      recordTraceSample(pt, 'move')
    }
    const cur = draftPointsRef.current
    if (cur.length === 0 || tool === 'select' || tool === 'text') return
    if (tool === 'freehand') {
      const last = cur[cur.length - 1]
      if (last && last.x_permille === pt.x_permille && last.y_permille === pt.y_permille) return
      const next = [...cur, pt]
      draftPointsRef.current = next
      setDraftPoints(next)
    } else {
      const next = [cur[0], pt]
      draftPointsRef.current = next
      setDraftPoints(next)
    }
  }

  const handlePointerUp = (e: ReactPointerEvent<SVGSVGElement>) => {
    const pt = toPermille(e)
    if (sessionId && frameId) {
      // V43-TRACK-C (INV-V43-09): Always capture trailing cursor sample on pointerup so fast strokes have >= 2 samples.
      const now = Date.now()
      if (traceOriginMsRef.current === null) traceOriginMsRef.current = now
      const tMs = Math.max(0, now - traceOriginMsRef.current)
      const targetRef =
        pickedElements.length > 0 ? Math.min(pickedElements.length, MAX_MULTI_SELECTED_ELEMENTS) : undefined
      recordCursorSample({
        t_ms: tMs,
        x_permille: pt.x_permille,
        y_permille: pt.y_permille,
        kind: 'click',
        ...(targetRef !== undefined ? { target_ref_idx: targetRef } : {}),
      })
    }
    const cur = draftPointsRef.current
    const activePointerId = activePointerIdRef.current
    clearDraft()
    if (activePointerId !== null) {
      try {
        if (e.currentTarget.hasPointerCapture?.(activePointerId)) {
          e.currentTarget.releasePointerCapture?.(activePointerId)
        }
      } catch {
        // Ignore release failures on synthetic events.
      }
    }
    if (cur.length === 0 || tool === 'select' || tool === 'text') return
    const last = cur[cur.length - 1]
    const finalPoints =
      tool === 'freehand'
        ? last && last.x_permille === pt.x_permille && last.y_permille === pt.y_permille
          ? cur
          : [...cur, pt]
        : [cur[0], pt]
    commitDraftStroke(finalPoints)
  }

  const handlePointerCancel = () => {
    clearDraft()
  }

  const handleLostPointerCapture = () => {
    const cur = draftPointsRef.current
    if (cur.length === 0) return
    clearDraft()
    commitDraftStroke(cur)
  }

  const activeCursor =
    replayCursorIndex != null && cursorSamples[replayCursorIndex]
      ? cursorSamples[replayCursorIndex]
      : cursorSamples[cursorSamples.length - 1] ?? null

  return (
    <svg
      data-slot="visual-overlay-svg"
      viewBox={`0 0 ${MAX_BRUSH_COORD_PERMILLE} ${MAX_BRUSH_COORD_PERMILLE}`}
      preserveAspectRatio="none"
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
      onPointerCancel={handlePointerCancel}
      onLostPointerCapture={handleLostPointerCapture}
      className={svgClassName}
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
        if (pts.length === 1) {
          return (
            <circle
              key={`stroke-${idx}`}
              data-brush-stroke-idx={idx}
              cx={pts[0].x_permille}
              cy={pts[0].y_permille}
              r={4}
              fill="var(--orange)"
            />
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

      {draftPoints.length >= 2 && (
        <polyline
          points={draftPoints.map((p) => `${p.x_permille},${p.y_permille}`).join(' ')}
          fill="none"
          stroke="var(--orange)"
          strokeWidth={5}
          strokeDasharray="10 6"
          strokeLinecap="round"
        />
      )}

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
  )
}

export interface VisualOverlayCanvasProps {
  sessionId: SessionId | null
  frameId: FrameId | null
  viewportWidth: number
  viewportHeight: number
  replayCursorIndex?: number | null
  tool?: OverlayTool
  onToolChange?: (tool: OverlayTool) => void
  textLabel?: string
  onTextLabelChange?: (label: string) => void
  hideEmbeddedStage?: boolean
  onSent?: () => void
}

export function VisualOverlayCanvas({
  sessionId,
  frameId,
  viewportWidth,
  viewportHeight,
  replayCursorIndex = null,
  tool: controlledTool,
  onToolChange,
  textLabel: controlledTextLabel,
  onTextLabelChange,
  hideEmbeddedStage = false,
  onSent,
}: VisualOverlayCanvasProps) {
  const { t } = useTranslation()
  const pickedElements = useAppStore((s) => s.pickedElements ?? EMPTY_PICKED_ELEMENTS)
  const brushStrokes = useAppStore((s) => s.brushStrokes ?? EMPTY_BRUSH_STROKES)
  const brushScreenshotRef = useAppStore((s) => s.brushScreenshotRef)
  const visualSubmitting = useAppStore((s) => s.visualSubmitting)
  const browserFreezePending = useAppStore((s) => s.browserFreezePending)
  const browserFrameLoading = useAppStore((s) => s.browserFrameLoading)
  const visualError = useAppStore((s) => s.visualError)
  const removePickedElement = useAppStore((s) => s.removePickedElement)
  const undoBrushStroke = useAppStore((s) => s.undoBrushStroke)
  const clearBrushStrokes = useAppStore((s) => s.clearBrushStrokes)
  const submitVisualAnnotationBundle = useAppStore((s) => s.submitVisualAnnotationBundle)

  const [internalTool, setInternalTool] = useState<OverlayTool>('select')
  const [internalTextLabel, setInternalTextLabel] = useState('')
  const tool = controlledTool ?? internalTool
  const setTool = onToolChange ?? setInternalTool
  const textLabel = controlledTextLabel ?? internalTextLabel
  const setTextLabel = onTextLabelChange ?? setInternalTextLabel

  // Contract §2.2: When `elements.length === 0`, Send is enabled ONLY with non-empty brush strokes
  // backed by a valid 64-hex latest-frame PNG SHA-256 `screenshot_ref` (pure CSS with 0 elements is rejected).
  const isFrameSettling = Boolean(browserFreezePending || browserFrameLoading)
  const hasValidBrush =
    brushStrokes.length > 0 && Boolean(brushScreenshotRef && isValidSha256Hex(brushScreenshotRef))
  const canSendVisual = Boolean(sessionId && !isFrameSettling && (pickedElements.length > 0 || hasValidBrush))

  const handleHumanConfirmSend = async () => {
    if (!sessionId || isFrameSettling) return
    const ok = await submitVisualAnnotationBundle(sessionId, true)
    if (ok) onSent?.()
  }

  return (
    <div
      data-slot="visual-overlay-canvas"
      data-auto-send="false"
      className="@container flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-2.5 shadow-[var(--shadow-card)]"
    >
      <div className="flex items-center justify-between gap-2 @max-[359px]:flex-wrap">
        <div className="flex items-center gap-1 @max-[359px]:flex-wrap" role="toolbar" aria-label={t('p2b.overlayToolbar')}>
          <ExpandableIconButton
            size="xs"
            variant="default"
            active={tool === 'select'}
            label={t('p2b.toolSelect')}
            icon={<MousePointerClick className="size-[13px]" />}
            countBadge={
              pickedElements.length > 0
                ? `${pickedElements.length}/${MAX_MULTI_SELECTED_ELEMENTS}`
                : null
            }
            data-overlay-tool="select"
            onClick={() => setTool('select')}
          />
          <ExpandableIconButton
            size="xs"
            variant="default"
            active={tool === 'freehand'}
            label={t('p2b.toolFreehand')}
            icon={<Pencil className="size-[13px]" />}
            data-overlay-tool="freehand"
            onClick={() => setTool('freehand')}
          />
          <ExpandableIconButton
            size="xs"
            variant="default"
            active={tool === 'rectangle'}
            label={t('p2b.toolRect')}
            icon={<Square className="size-[13px]" />}
            data-overlay-tool="rectangle"
            onClick={() => setTool('rectangle')}
          />
          <ExpandableIconButton
            size="xs"
            variant="default"
            active={tool === 'arrow'}
            label={t('p2b.toolArrow')}
            icon={<ArrowRight className="size-[13px]" />}
            data-overlay-tool="arrow"
            onClick={() => setTool('arrow')}
          />
          <ExpandableIconButton
            size="xs"
            variant="default"
            active={tool === 'text'}
            label={t('p2b.toolText')}
            icon={<Type className="size-[13px]" />}
            data-overlay-tool="text"
            onClick={() => setTool('text')}
          />
        </div>

        <div className="flex shrink-0 items-center gap-1.5 @max-[359px]:flex-wrap">
          <ExpandableIconButton
            size="xs"
            variant="ghost"
            disabled={brushStrokes.length === 0}
            label={t('p2b.undoStroke')}
            icon={<Undo2 className="size-[13px]" />}
            data-overlay-undo-btn
            onClick={undoBrushStroke}
          />
          <ExpandableIconButton
            size="xs"
            variant="ghost"
            disabled={brushStrokes.length === 0}
            label={t('p2b.clearStrokes')}
            icon={<Eraser className="size-[13px]" />}
            data-overlay-clear-btn
            onClick={clearBrushStrokes}
          />
          <Button
            size="xs"
            variant="primary"
            loading={visualSubmitting || isFrameSettling}
            disabled={!canSendVisual}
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

      {!hideEmbeddedStage && (
        <div className="relative aspect-[16/9] w-full overflow-hidden rounded-[var(--r-sm)] bg-inset">
          <VisualOverlaySvgLayer
            sessionId={sessionId}
            frameId={frameId}
            viewportWidth={viewportWidth}
            viewportHeight={viewportHeight}
            tool={tool}
            textLabel={textLabel}
            onTextLabelConsumed={() => setTextLabel('')}
            replayCursorIndex={replayCursorIndex}
          />
        </div>
      )}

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
        <div role="alert" className="flex flex-col gap-0.5 text-[11.5px] text-red-ink" data-visual-overlay-error>
          <span>{formatProtocolErrorMessage(visualError)}</span>
          {(visualError.code === 'conflict' || visualError.code === 'stale_attempt_epoch') && (
            <span className="text-[11px] text-ink-3" data-visual-overlay-error-guidance>
              {t('p2b.visualConflictRecoveryHint')}
            </span>
          )}
        </div>
      )}
    </div>
  )
}
