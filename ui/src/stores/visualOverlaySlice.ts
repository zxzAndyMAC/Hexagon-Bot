// ADE-CORE-P2 Wave P2-B Visual Overlay Store Slice:
// - Pure-CDP multi-selection up to 8 elements (`#1..#8`) pinned to `document_epoch`
// - Inline CSS live tweak ledger (`CssDiffPatch`) with safe CSS property/value validation
// - Normalized `0..=1000` dual-channel brush strokes anchored to nearest `#1..#8` element
// - 20Hz sparse cursor trace (`<= 200` samples in 10s, `< 8 KiB`) + 3..=6 semantic keyframes
// - Fail-closed human confirmation: `requires_human_confirmation === true`, `auto_send_allowed === false`
import {
  MAX_BRUSH_COORD_PERMILLE,
  MAX_BRUSH_POINTS_PER_STROKE,
  MAX_BRUSH_STROKES,
  MAX_CSS_MUTATIONS_PER_REQUEST,
  MAX_CURSOR_TRACE_DURATION_MS,
  MAX_CURSOR_TRACE_SAMPLES,
  MAX_MULTI_SELECTED_ELEMENTS,
  MAX_SEMANTIC_KEYFRAMES,
  MIN_SEMANTIC_KEYFRAMES,
  isValidSha256Hex,
  type BrowserFrameSummary,
  type BrushPoint,
  type BrushStroke,
  type CssDiffEntry,
  type CssDiffPatch,
  type CssRevertTarget,
  type CssStyleMutation,
  type CursorSample,
  type FrameId,
  type ImagePoint,
  type MultiElementAnnotationBundle,
  type PickedElement,
  type ProtocolError,
  type SafeU64,
  type SemanticKeyframe,
  type SessionId,
  type Sha256Hex,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { normalizeProtocolError, type HexClient } from '@/transport/client'

export const EMPTY_PICKED_ELEMENTS: readonly PickedElement[] = Object.freeze([])
export const EMPTY_CSS_DIFF_ENTRIES: readonly CssDiffEntry[] = Object.freeze([])
export const EMPTY_BRUSH_STROKES: readonly BrushStroke[] = Object.freeze([])
export const EMPTY_CURSOR_SAMPLES: readonly CursorSample[] = Object.freeze([])
export const EMPTY_SEMANTIC_KEYFRAMES: readonly SemanticKeyframe[] = Object.freeze([])

export const CURSOR_SAMPLE_INTERVAL_MS = 50 as const // 20Hz
export const MAX_CURSOR_TRACE_BYTES = 8_192 as const
export const MAX_VISUAL_BUNDLE_WIRE_BYTES = 56 * 1024 // < 56 KiB UDS frame budget (INV-V43-09)

const visualUtf8Encoder = new TextEncoder()

function stripNullishOptionals<V>(value: V): V {
  if (Array.isArray(value)) {
    return value.map((item) => stripNullishOptionals(item)) as unknown as V
  }
  if (value !== null && typeof value === 'object') {
    const out: Record<string, unknown> = {}
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      if (v === undefined || v === null) continue
      out[k] = stripNullishOptionals(v)
    }
    return out as V
  }
  return value
}

function downsampleStrokePoints(points: readonly BrushPoint[], targetLen: number): BrushPoint[] {
  if (points.length <= targetLen || targetLen < 2) return [...points]
  const out: BrushPoint[] = [points[0]]
  const step = (points.length - 1) / (targetLen - 1)
  for (let i = 1; i < targetLen - 1; i += 1) {
    out.push(points[Math.round(i * step)])
  }
  out.push(points[points.length - 1])
  return out
}

function fitBrushStrokesToWireBudget(
  buildPayload: (strokes: BrushStroke[]) => unknown,
  strokes: BrushStroke[],
  maxBytes = MAX_VISUAL_BUNDLE_WIRE_BYTES,
): BrushStroke[] {
  let current = strokes
  for (let pass = 0; pass < 8; pass += 1) {
    const wireLen = visualUtf8Encoder.encode(JSON.stringify(buildPayload(current))).byteLength
    if (wireLen <= maxBytes) return current
    let shrunk = false
    current = current.map((stroke) => {
      const pts = stroke.points ?? []
      if (stroke.kind.kind !== 'freehand' || pts.length <= 4) return stroke
      shrunk = true
      const nextTarget = Math.max(4, Math.ceil(pts.length / 2))
      return { ...stroke, points: downsampleStrokePoints(pts, nextTarget) }
    })
    if (!shrunk) break
  }
  return current
}

/** Strictly aligned with `crates/hex-desktop/src/bridge/validation.rs::valid_css_property`. */
export const ALLOWED_CSS_PROPERTIES = Object.freeze([
  'color',
  'background-color',
  'border-color',
  'font-size',
  'font-weight',
  'line-height',
  'width',
  'height',
  'display',
  'opacity',
  'padding',
  'margin',
  'gap',
  'border-radius',
] as const)

export type AllowedCssProperty = (typeof ALLOWED_CSS_PROPERTIES)[number]

const ALLOWED_CSS_PROP_SET: ReadonlySet<string> = new Set(ALLOWED_CSS_PROPERTIES)
const ALLOWED_CSS_FN_SET: ReadonlySet<string> = new Set([
  'rgb',
  'rgba',
  'hsl',
  'hsla',
  'calc',
  'min',
  'max',
  'clamp',
])

export function isSafeCssProperty(prop: string): prop is AllowedCssProperty {
  return ALLOWED_CSS_PROP_SET.has(prop)
}

/**
 * Strictly aligned with `crates/hex-desktop/src/bridge/validation.rs::valid_css_value`:
 * blocks `url(javascript:...)`, `expression(...)`, `@import`, control chars, and arbitrary functions.
 */
export function isSafeCssValue(value: string): boolean {
  if (value.trim().length === 0 || value.length > 256) return false
  const lower = value.toLowerCase()
  if (
    lower.includes('javascript:') ||
    lower.includes('expression(') ||
    lower.includes('@import') ||
    lower.includes('url(')
  ) {
    return false
  }
  let depth = 0
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return false
    const ch = value[i]
    if (ch === '(') {
      const before = value.slice(0, i)
      const name = before.split(/[ (,]/).pop() ?? ''
      if (!ALLOWED_CSS_FN_SET.has(name)) return false
      depth += 1
    } else if (ch === ')') {
      if (depth === 0) return false
      depth -= 1
    } else if (!/[A-Za-z0-9 .\-+%#,*]/.test(ch)) {
      return false
    }
  }
  return depth === 0
}

export function clampPermille(value: number): number {
  if (!Number.isFinite(value)) return 0
  return Math.max(0, Math.min(MAX_BRUSH_COORD_PERMILLE, Math.round(value)))
}

/** Clamps a normalized 0..=1000 coordinate strictly into `[0, span - 1] + 0.5` (never `== span`). */
export function clampOverlayPickCoord(permille: number, span: number): number {
  const safeSpan = Math.max(1, Math.floor(span))
  const maxIdx = Math.max(0, safeSpan - 1)
  const rawIdx = Math.floor((clampPermille(permille) / MAX_BRUSH_COORD_PERMILLE) * safeSpan)
  return Math.max(0, Math.min(maxIdx, rawIdx)) + 0.5
}

/**
 * Anchors a normalized `0..=1000` brush stroke to the nearest picked element `#1..#8`
 * using element viewport bboxes. Always returns 1-based indices within `1..=elements.length`.
 */
export function anchorStrokeToElements(
  points: readonly BrushPoint[],
  elements: readonly PickedElement[],
  viewportWidth: number,
  viewportHeight: number,
): number[] {
  if (elements.length === 0) return []
  if (points.length === 0) return [1]
  const vw = Math.max(1, viewportWidth)
  const vh = Math.max(1, viewportHeight)
  let sumX = 0
  let sumY = 0
  for (const pt of points) {
    sumX += pt.x_permille
    sumY += pt.y_permille
  }
  const cx = sumX / points.length
  const cy = sumY / points.length

  const inside: number[] = []
  let nearestIdx = 1
  let nearestDist = Number.POSITIVE_INFINITY
  elements.forEach((el, idx) => {
    const refIdx = idx + 1
    const bx = el.bbox.x ?? 0
    const by = el.bbox.y ?? 0
    const bw = el.bbox.width ?? 0
    const bh = el.bbox.height ?? 0
    const left = (bx / vw) * MAX_BRUSH_COORD_PERMILLE
    const top = (by / vh) * MAX_BRUSH_COORD_PERMILLE
    const right = ((bx + bw) / vw) * MAX_BRUSH_COORD_PERMILLE
    const bottom = ((by + bh) / vh) * MAX_BRUSH_COORD_PERMILLE
    if (cx >= left && cx <= right && cy >= top && cy <= bottom) {
      inside.push(refIdx)
    }
    const ex = (left + right) / 2
    const ey = (top + bottom) / 2
    const dist = Math.hypot(cx - ex, cy - ey)
    if (dist < nearestDist) {
      nearestDist = dist
      nearestIdx = refIdx
    }
  })
  return inside.length > 0 ? inside : [nearestIdx]
}

export function estimateCursorTraceBytes(samples: readonly CursorSample[]): number {
  return JSON.stringify(samples).length
}

/** Enforce invariant: automated send of untrusted web annotations is strictly forbidden. */
export const VISUAL_ANNOTATION_AUTO_SEND_ALLOWED = false as const

export interface VisualOverlaySlice {
  visualDocumentEpoch: SafeU64 | null
  pickedElements: PickedElement[]
  cssDiffPatch: CssDiffPatch | null
  cssStaleEpochWarning: boolean
  brushStrokes: BrushStroke[]
  brushScreenshotRef: Sha256Hex | null
  cursorSamples: CursorSample[]
  cursorKeyframes: SemanticKeyframe[]
  visualSubmitting: boolean
  visualBusy: boolean
  visualError: ProtocolError | null
  lastVisualBundleAccepted: {
    sessionId: SessionId
    documentEpoch: SafeU64
    elementCount: number
  } | null

  syncVisualDocumentEpoch: (epoch: SafeU64) => void
  pickBrowserElement: (
    sessionId: SessionId,
    frameId: FrameId,
    point: ImagePoint,
  ) => Promise<PickedElement | null>
  removePickedElement: (indexZeroBased: number) => void
  clearPickedElements: () => void
  previewBrowserCssEdits: (
    sessionId: SessionId,
    expectedDocumentEpoch: SafeU64,
    edits: CssStyleMutation[],
  ) => Promise<CssDiffPatch | null>
  revertBrowserCssEdits: (
    sessionId: SessionId,
    expectedDocumentEpoch: SafeU64,
    target: CssRevertTarget,
  ) => Promise<boolean>
  addBrushStroke: (
    stroke: BrushStroke,
    viewport?: { width: number; height: number },
  ) => boolean
  undoBrushStroke: () => void
  clearBrushStrokes: () => void
  setBrushScreenshotRef: (sha256: Sha256Hex | null) => void
  recordCursorSample: (sample: CursorSample) => boolean
  recordCursorKeyframe: (keyframe: SemanticKeyframe) => boolean
  setCursorKeyframes: (keyframes: SemanticKeyframe[]) => void
  clearCursorTrace: () => void
  submitVisualAnnotationBundle: (
    sessionId: SessionId,
    humanConfirmed: boolean,
  ) => Promise<boolean>
  clearVisualError: () => void
  resetVisualOverlayTransient: () => void
  resetVisualOverlayState: () => void
}

export interface VisualOverlaySliceHost extends VisualOverlaySlice {
  client: HexClient
  browserFrame?: BrowserFrameSummary | null
  browserSessionId?: SessionId | null
  fetchBrowserFrameBlob?: (sessionId: SessionId, frame: BrowserFrameSummary) => Promise<string | null>
}

export function createVisualOverlaySlice<T extends VisualOverlaySliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): VisualOverlaySlice {
  let reqSeq = 0
  let inFlightPick = false
  let inFlightCss = false
  let inFlightSubmit = false
  let cursorWindowOffsetMs = 0

  // INV-V47-TAIL-03: Refresh frozen annotation frame after CSS preview/revert without breaking
  // browserCuaSlice's unsolicited push lock and with 0 extra CDP captures.
  const refreshAnnotatedFrameAfterCssMutation = async (
    client: HexClient,
    sessionId: SessionId,
    expectedDocumentEpoch: SafeU64,
  ): Promise<void> => {
    try {
      const summaryRes = await client.query({
        op: 'get_browser_frame_summary',
        session_id: sessionId,
      })
      if (get().client !== client || summaryRes.op !== 'browser_frame_summary') return
      const latest = summaryRes.frame ?? null
      if (!latest || latest.frame_id.document_epoch !== expectedDocumentEpoch) return
      const cur = get()
      if (cur.browserSessionId && cur.browserSessionId !== sessionId) return
      const prevFrame = cur.browserFrame ?? null
      const isNewer =
        !prevFrame ||
        prevFrame.frame_id.document_epoch !== latest.frame_id.document_epoch ||
        latest.frame_id.sequence > prevFrame.frame_id.sequence
      if (!isNewer) return
      set({ browserFrame: latest } as Partial<T>)
      if (latest.png_byte_len > 0) {
        await get().fetchBrowserFrameBlob?.(sessionId, latest)
      }
    } catch {
      // Non-fatal: CSS edit/revert succeeded; keep pickedElements, brushStrokes, and cssDiffPatch intact.
    }
  }

  return {
    visualDocumentEpoch: null,
    pickedElements: [],
    cssDiffPatch: null,
    cssStaleEpochWarning: false,
    brushStrokes: [],
    brushScreenshotRef: null,
    cursorSamples: [],
    cursorKeyframes: [],
    visualSubmitting: false,
    visualBusy: false,
    visualError: null,
    lastVisualBundleAccepted: null,

    syncVisualDocumentEpoch: (epoch) => {
      const cur = get().visualDocumentEpoch
      if (cur === epoch) return
      cursorWindowOffsetMs = 0
      const hadPendingEdits =
        cur !== null &&
        (get().pickedElements.length > 0 ||
          (get().cssDiffPatch?.entries?.length ?? 0) > 0 ||
          get().brushStrokes.length > 0)
      const patch: Partial<VisualOverlaySlice> = {
        visualDocumentEpoch: epoch,
        pickedElements: [],
        cssDiffPatch: null,
        cssStaleEpochWarning: hadPendingEdits,
        brushStrokes: [],
        cursorSamples: [],
        cursorKeyframes: [],
        visualError: null,
      }
      set(patch as Partial<T>)
    },

    pickBrowserElement: async (sessionId, frameId, point) => {
      if (inFlightPick) return null
      const cur = get()
      if (cur.visualDocumentEpoch !== null && cur.visualDocumentEpoch !== frameId.document_epoch) {
        cur.syncVisualDocumentEpoch(frameId.document_epoch)
      }
      if (get().pickedElements.length >= MAX_MULTI_SELECTED_ELEMENTS) {
        set({
          visualError: {
            code: 'validation_failed',
            message: i18n.t('p2b.errors.maxElementsSelected', { max: MAX_MULTI_SELECTED_ELEMENTS }),
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        } as Partial<T>)
        return null
      }
      const client = get().client
      const seq = (reqSeq += 1)
      inFlightPick = true
      set({ visualBusy: true, visualError: null } as Partial<T>)
      try {
        const res = await client.command({
          op: 'pick_browser_element',
          session_id: sessionId,
          frame_id: frameId,
          point,
        })
        if (get().client !== client || seq !== reqSeq) return null
        if (res.op !== 'browser_element_picked') return null
        const el: PickedElement = {
          ...res.element,
          trust: 'untrusted_web_content',
          requires_human_confirmation: true,
        }
        set((s) => {
          const sameEpoch = s.visualDocumentEpoch === null || s.visualDocumentEpoch === el.document_epoch
          const base = sameEpoch ? s.pickedElements : []
          const existingIdx = base.findIndex(
            (item) =>
              item.css_selector === el.css_selector &&
              (item.style_sheet_id ?? null) === (el.style_sheet_id ?? null),
          )
          if (existingIdx >= 0) {
            const next = base.slice()
            next[existingIdx] = el
            return {
              visualDocumentEpoch: el.document_epoch,
              pickedElements: next,
              cssStaleEpochWarning: false,
              visualError: null,
            } as Partial<T>
          }
          if (base.length >= MAX_MULTI_SELECTED_ELEMENTS) return {} as Partial<T>
          return {
            visualDocumentEpoch: el.document_epoch,
            pickedElements: [...base, el],
            cssStaleEpochWarning: false,
            visualError: null,
          } as Partial<T>
        })
        return el
      } catch (err) {
        if (get().client === client) {
          set({ visualError: normalizeProtocolError(err) } as Partial<T>)
        }
        return null
      } finally {
        inFlightPick = false
        set({ visualBusy: false } as Partial<T>)
      }
    },

    removePickedElement: (indexZeroBased) => {
      set((s) => {
        if (indexZeroBased < 0 || indexZeroBased >= s.pickedElements.length) {
          return { visualError: null } as Partial<T>
        }
        const removedRef = indexZeroBased + 1
        const nextElements = s.pickedElements.filter((_, idx) => idx !== indexZeroBased)
        const nextElemCount = nextElements.length

        // Prune removed element CSS diffs & re-index remaining ref_index values.
        let nextCssDiffPatch = s.cssDiffPatch
        if (nextCssDiffPatch) {
          const remainingEntries = (nextCssDiffPatch.entries ?? [])
            .filter((entry) => entry.ref_index !== removedRef)
            .map((entry) =>
              entry.ref_index > removedRef ? { ...entry, ref_index: entry.ref_index - 1 } : entry,
            )
          nextCssDiffPatch =
            nextElemCount > 0 && remainingEntries.length > 0
              ? { ...nextCssDiffPatch, entries: remainingEntries }
              : null
        }

        // Re-index brush stroke element anchors (pure brush keeps empty anchors when 0 elements remain).
        const nextStrokes = s.brushStrokes.map((stroke) => {
          if (nextElemCount === 0) return { ...stroke, anchored_element_indices: [] }
          const remapped = [
            ...new Set(
              (stroke.anchored_element_indices ?? [])
                .filter((i) => i !== removedRef)
                .map((i) => (i > removedRef ? i - 1 : i))
                .filter((i) => i >= 1 && i <= nextElemCount),
            ),
          ]
          return { ...stroke, anchored_element_indices: remapped.length > 0 ? remapped : [1] }
        })

        // Re-index cursor sample target_ref_idx (omitting field when no element targeted).
        const nextSamples = s.cursorSamples.map((sample) => {
          const ref = sample.target_ref_idx
          if (nextElemCount === 0 || ref == null || ref === removedRef) {
            const { target_ref_idx: _omit, ...rest } = sample
            return rest
          }
          const mapped = ref > removedRef ? ref - 1 : ref
          if (mapped < 1 || mapped > nextElemCount) {
            const { target_ref_idx: _omit, ...rest } = sample
            return rest
          }
          return { ...sample, target_ref_idx: mapped }
        })

        return {
          pickedElements: nextElements,
          cssDiffPatch: nextCssDiffPatch,
          brushStrokes: nextStrokes,
          cursorSamples: nextSamples,
          visualError: null,
        } as Partial<T>
      })
    },

    clearPickedElements: () => {
      const patch: Partial<VisualOverlaySlice> = {
        pickedElements: [],
        cssDiffPatch: null,
        brushStrokes: [],
        visualError: null,
      }
      set(patch as Partial<T>)
    },

    previewBrowserCssEdits: async (sessionId, expectedDocumentEpoch, edits) => {
      if (inFlightCss) return null
      if (edits.length === 0 || edits.length > MAX_CSS_MUTATIONS_PER_REQUEST) {
        set({
          visualError: {
            code: 'validation_failed',
            message: i18n.t('p2b.errors.invalidCssMutationCount'),
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        } as Partial<T>)
        return null
      }
      for (const edit of edits) {
        if (
          edit.ref_index < 1 ||
          edit.ref_index > MAX_MULTI_SELECTED_ELEMENTS ||
          !isSafeCssProperty(edit.property) ||
          !isSafeCssValue(edit.value)
        ) {
          set({
            visualError: {
              code: 'validation_failed',
              message: i18n.t('p2b.errors.unsafeCssEditRejected', { property: edit.property }),
              retryable: false,
              recovery_action: { kind: 'none' },
            },
          } as Partial<T>)
          return null
        }
      }
      const client = get().client
      const seq = (reqSeq += 1)
      inFlightCss = true
      set({ visualBusy: true, visualError: null } as Partial<T>)
      try {
        const res = await client.command({
          op: 'preview_browser_css_edits',
          session_id: sessionId,
          expected_document_epoch: expectedDocumentEpoch,
          edits,
        })
        if (get().client !== client || seq !== reqSeq) return null
        if (res.op !== 'browser_css_edits_previewed') return null
        const patch: CssDiffPatch = {
          ...res.patch,
          trust: 'untrusted_web_content',
          requires_human_confirmation: true,
        }
        let mergedPatch: CssDiffPatch = patch
        set((s) => {
          const sameEpoch = s.cssDiffPatch && s.cssDiffPatch.document_epoch === patch.document_epoch
          const mergedMap = new Map<string, CssDiffEntry>()
          if (sameEpoch && s.cssDiffPatch?.entries) {
            for (const existing of s.cssDiffPatch.entries) {
              mergedMap.set(`${existing.ref_index}:${existing.property}`, existing)
            }
          }
          for (const incoming of patch.entries ?? []) {
            const key = `${incoming.ref_index}:${incoming.property}`
            const prev = mergedMap.get(key)
            mergedMap.set(
              key,
              prev && incoming.before === prev.after ? { ...incoming, before: prev.before } : incoming,
            )
          }
          const mergedEntries = [...mergedMap.values()].sort(
            (a, b) => a.ref_index - b.ref_index || a.property.localeCompare(b.property),
          )
          mergedPatch = { ...patch, entries: mergedEntries }
          return {
            visualDocumentEpoch: patch.document_epoch,
            cssDiffPatch: mergedPatch,
            cssStaleEpochWarning: false,
            visualError: null,
          } as Partial<T>
        })
        await refreshAnnotatedFrameAfterCssMutation(client, sessionId, patch.document_epoch)
        return mergedPatch
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set({
            visualError: pe,
            cssStaleEpochWarning: pe.code === 'conflict' || pe.code === 'stale_attempt_epoch',
          } as Partial<T>)
        }
        return null
      } finally {
        inFlightCss = false
        set({ visualBusy: false } as Partial<T>)
      }
    },

    revertBrowserCssEdits: async (sessionId, expectedDocumentEpoch, target) => {
      if (inFlightCss) return false
      const client = get().client
      inFlightCss = true
      set({ visualBusy: true, visualError: null } as Partial<T>)
      try {
        const res = await client.command({
          op: 'revert_browser_css_edits',
          session_id: sessionId,
          expected_document_epoch: expectedDocumentEpoch,
          target,
        })
        if (get().client !== client) return false
        if (res.op !== 'browser_css_edits_reverted') return false
        set((s) => {
          if (target.kind === 'all' || !s.cssDiffPatch) {
            return { cssDiffPatch: null, visualError: null } as Partial<T>
          }
          const remaining = (s.cssDiffPatch.entries ?? []).filter((entry) => {
            if (target.kind === 'element') return entry.ref_index !== target.ref_index
            return !(entry.ref_index === target.ref_index && entry.property === target.property)
          })
          return {
            cssDiffPatch:
              remaining.length > 0 ? { ...s.cssDiffPatch, entries: remaining } : null,
            visualError: null,
          } as Partial<T>
        })
        await refreshAnnotatedFrameAfterCssMutation(client, sessionId, expectedDocumentEpoch)
        return true
      } catch (err) {
        if (get().client === client) {
          set({ visualError: normalizeProtocolError(err) } as Partial<T>)
        }
        return false
      } finally {
        inFlightCss = false
        set({ visualBusy: false } as Partial<T>)
      }
    },

    addBrushStroke: (stroke, viewport) => {
      const cur = get()
      if (cur.brushStrokes.length >= MAX_BRUSH_STROKES) return false
      const rawPoints = stroke.points ?? []
      if (rawPoints.length === 0) return false
      const clampedRaw: BrushPoint[] = rawPoints
        .slice(0, MAX_BRUSH_POINTS_PER_STROKE)
        .map((pt) => ({
          x_permille: clampPermille(pt.x_permille),
          y_permille: clampPermille(pt.y_permille),
        }))
      const dedupedRaw: BrushPoint[] = []
      for (const pt of clampedRaw) {
        const prev = dedupedRaw[dedupedRaw.length - 1]
        if (prev && prev.x_permille === pt.x_permille && prev.y_permille === pt.y_permille) continue
        dedupedRaw.push(pt)
      }
      if (
        (stroke.kind.kind === 'freehand' ||
          stroke.kind.kind === 'rectangle' ||
          stroke.kind.kind === 'arrow') &&
        dedupedRaw.length < 2
      ) {
        return false
      }
      const clampedPoints: BrushPoint[] =
        stroke.kind.kind === 'rectangle' || stroke.kind.kind === 'arrow'
          ? [dedupedRaw[0], dedupedRaw[dedupedRaw.length - 1]]
          : stroke.kind.kind === 'text'
            ? [dedupedRaw[0]]
            : dedupedRaw
      const elemCount = cur.pickedElements.length
      let anchors: number[] = []
      if (elemCount > 0) {
        const explicitAnchors = [
          ...new Set(
            (stroke.anchored_element_indices ?? []).filter((i) => i >= 1 && i <= elemCount),
          ),
        ]
        anchors =
          explicitAnchors.length > 0
            ? explicitAnchors
            : anchorStrokeToElements(
                clampedPoints,
                cur.pickedElements,
                viewport?.width ?? 1280,
                viewport?.height ?? 750,
              )
        if (anchors.length === 0) anchors = [1]
      }
      const normalized: BrushStroke = {
        kind: stroke.kind,
        points: clampedPoints,
        anchored_element_indices: anchors,
      }
      set((s) => ({ brushStrokes: [...s.brushStrokes, normalized], visualError: null }) as Partial<T>)
      return true
    },

    undoBrushStroke: () => {
      set((s) => ({ brushStrokes: s.brushStrokes.slice(0, -1), visualError: null }) as Partial<T>)
    },

    clearBrushStrokes: () => {
      const patch: Partial<VisualOverlaySlice> = { brushStrokes: [], visualError: null }
      set(patch as Partial<T>)
    },

    setBrushScreenshotRef: (brushScreenshotRef) => {
      set({ brushScreenshotRef } as Partial<T>)
    },

    recordCursorSample: (sample) => {
      if (!Number.isFinite(sample.t_ms) || sample.t_ms < 0) return false
      const state = get()
      let samples = state.cursorSamples
      let keyframes = state.cursorKeyframes
      if (samples.length === 0 && keyframes.length === 0) {
        cursorWindowOffsetMs = 0
      }

      const rawMs = Math.floor(sample.t_ms)
      let relMs = Math.max(0, rawMs - cursorWindowOffsetMs)
      const maxValidT = MAX_CURSOR_TRACE_DURATION_MS - 1

      // 10-second rolling window: rebase BOTH samples and keyframes so `0 <= t_ms < 10_000` always holds.
      if (relMs >= MAX_CURSOR_TRACE_DURATION_MS) {
        const shift = relMs - maxValidT
        cursorWindowOffsetMs += shift
        relMs = maxValidT
        samples = samples
          .map((item) => ({ ...item, t_ms: item.t_ms - shift }))
          .filter((item) => item.t_ms >= 0 && item.t_ms < MAX_CURSOR_TRACE_DURATION_MS)
        keyframes = keyframes
          .map((kf) => ({ ...kf, t_ms: kf.t_ms - shift }))
          .filter((kf) => kf.t_ms >= 0 && kf.t_ms < MAX_CURSOR_TRACE_DURATION_MS)
      }

      const last = samples[samples.length - 1]
      if (last) {
        if (relMs < last.t_ms) relMs = last.t_ms
        if (sample.kind === 'move' && relMs - last.t_ms < CURSOR_SAMPLE_INTERVAL_MS) {
          return false
        }
      }

      const elemCount = state.pickedElements.length
      const validRef =
        elemCount > 0 &&
        sample.target_ref_idx != null &&
        sample.target_ref_idx >= 1 &&
        sample.target_ref_idx <= elemCount
          ? sample.target_ref_idx
          : undefined
      const clamped: CursorSample = {
        t_ms: relMs,
        x_permille: clampPermille(sample.x_permille),
        y_permille: clampPermille(sample.y_permille),
        kind: sample.kind,
        ...(validRef !== undefined ? { target_ref_idx: validRef } : {}),
      }

      let next = [...samples, clamped]
      while (
        next.length > MAX_CURSOR_TRACE_SAMPLES ||
        (next.length > 1 && estimateCursorTraceBytes(next) > MAX_CURSOR_TRACE_BYTES)
      ) {
        next = next.slice(1)
      }
      if (estimateCursorTraceBytes(next) > MAX_CURSOR_TRACE_BYTES) return false
      set({ cursorSamples: next, cursorKeyframes: keyframes } as Partial<T>)
      return true
    },

    recordCursorKeyframe: (keyframe) => {
      if (!Number.isFinite(keyframe.t_ms) || keyframe.t_ms < 0) return false
      const state = get()
      let samples = state.cursorSamples
      let keyframes = state.cursorKeyframes
      const rawMs = Math.floor(keyframe.t_ms)
      let relMs = Math.max(0, rawMs - cursorWindowOffsetMs)
      const maxValidT = MAX_CURSOR_TRACE_DURATION_MS - 1
      if (relMs >= MAX_CURSOR_TRACE_DURATION_MS) {
        const shift = relMs - maxValidT
        cursorWindowOffsetMs += shift
        relMs = maxValidT
        samples = samples
          .map((item) => ({ ...item, t_ms: item.t_ms - shift }))
          .filter((item) => item.t_ms >= 0 && item.t_ms < MAX_CURSOR_TRACE_DURATION_MS)
        keyframes = keyframes
          .map((kf) => ({ ...kf, t_ms: kf.t_ms - shift }))
          .filter((kf) => kf.t_ms >= 0 && kf.t_ms < MAX_CURSOR_TRACE_DURATION_MS)
      }

      const lastKf = keyframes[keyframes.length - 1]
      if (lastKf && relMs <= lastKf.t_ms) {
        if (lastKf.t_ms < maxValidT) relMs = lastKf.t_ms + 1
        else keyframes = keyframes.slice(0, -1)
      }
      const nextKf: SemanticKeyframe = { ...keyframe, t_ms: relMs }
      const merged = [...keyframes, nextKf].slice(-MAX_SEMANTIC_KEYFRAMES)
      set({ cursorSamples: samples, cursorKeyframes: merged } as Partial<T>)
      return true
    },

    setCursorKeyframes: (keyframes) => {
      const normalized: SemanticKeyframe[] = []
      for (const kf of keyframes) {
        const tMs = Math.max(0, Math.floor(kf.t_ms))
        if (tMs >= MAX_CURSOR_TRACE_DURATION_MS) continue
        const prev = normalized[normalized.length - 1]
        if (prev && tMs <= prev.t_ms) continue
        normalized.push({ ...kf, t_ms: tMs })
        if (normalized.length >= MAX_SEMANTIC_KEYFRAMES) break
      }
      set({ cursorKeyframes: normalized } as Partial<T>)
    },

    clearCursorTrace: () => {
      cursorWindowOffsetMs = 0
      const patch: Partial<VisualOverlaySlice> = {
        cursorSamples: [],
        cursorKeyframes: [],
        visualError: null,
      }
      set(patch as Partial<T>)
    },

    submitVisualAnnotationBundle: async (sessionId, humanConfirmed) => {
      // Fail-closed INV-P2-07: NEVER allow automated submission without explicit human confirmation.
      if (!humanConfirmed || VISUAL_ANNOTATION_AUTO_SEND_ALLOWED) {
        set({
          visualError: {
            code: 'permission_denied_by_user',
            message: i18n.t('p2b.errors.humanConfirmRequired'),
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        } as Partial<T>)
        return false
      }
      if (inFlightSubmit) return false
      const s = get()
      if (s.visualDocumentEpoch === null) {
        set({
          visualError: {
            code: 'validation_failed',
            message: i18n.t('p2b.errors.noActiveEpoch'),
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        } as Partial<T>)
        return false
      }
      const epoch = s.visualDocumentEpoch
      const elemCount = s.pickedElements.length
      const normalizedStrokes: BrushStroke[] = s.brushStrokes.map((stroke) => {
        if (elemCount === 0) {
          return { ...stroke, anchored_element_indices: [] }
        }
        const deduped = [
          ...new Set(
            (stroke.anchored_element_indices ?? []).filter((i) => i >= 1 && i <= elemCount),
          ),
        ]
        return {
          ...stroke,
          anchored_element_indices: deduped.length > 0 ? deduped : [1],
        }
      })
      const validBrush =
        normalizedStrokes.length > 0 && s.brushScreenshotRef && isValidSha256Hex(s.brushScreenshotRef)
          ? {
              trust: 'untrusted_web_content' as const,
              document_epoch: epoch,
              screenshot_ref: s.brushScreenshotRef,
              strokes: normalizedStrokes,
              requires_human_confirmation: true,
            }
          : null
      // Contract §2.2: `elements.is_empty()` is allowed ONLY when `bundle.brush.is_some()`
      // (non-empty strokes + valid 64-hex PNG SHA-256 `screenshot_ref` + `human_confirmed === true`).
      if (elemCount === 0 && !validBrush) {
        set({
          visualError: {
            code: 'validation_failed',
            message:
              s.brushStrokes.length > 0
                ? i18n.t('p2b.errors.waitingForScreenshotDigest')
                : i18n.t('p2b.errors.selectOrDrawRequired'),
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        } as Partial<T>)
        return false
      }
      // Omit undefined/null optional fields so wire payloads have 0 explicit `null` probes (fields.rs MAX_OMITTED_PROBES = 32).
      const sanitizedSamples: CursorSample[] = s.cursorSamples
        .filter((sample) => sample.t_ms >= 0 && sample.t_ms < MAX_CURSOR_TRACE_DURATION_MS)
        .map((sample) => {
          const validRef =
            elemCount > 0 &&
            sample.target_ref_idx != null &&
            sample.target_ref_idx >= 1 &&
            sample.target_ref_idx <= elemCount
              ? sample.target_ref_idx
              : undefined
          return {
            t_ms: Math.floor(sample.t_ms),
            x_permille: clampPermille(sample.x_permille),
            y_permille: clampPermille(sample.y_permille),
            kind: sample.kind,
            ...(validRef !== undefined ? { target_ref_idx: validRef } : {}),
          }
        })
      const sanitizedKeyframes: SemanticKeyframe[] = []
      for (const kf of s.cursorKeyframes) {
        const tMs = Math.floor(kf.t_ms)
        if (tMs < 0 || tMs >= MAX_CURSOR_TRACE_DURATION_MS) continue
        const prev = sanitizedKeyframes[sanitizedKeyframes.length - 1]
        if (prev && tMs <= prev.t_ms) continue
        sanitizedKeyframes.push({ ...kf, t_ms: tMs })
        if (sanitizedKeyframes.length >= MAX_SEMANTIC_KEYFRAMES) break
      }
      const validTrace =
        sanitizedSamples.length > 0 &&
        sanitizedKeyframes.length >= MIN_SEMANTIC_KEYFRAMES &&
        sanitizedKeyframes.length <= MAX_SEMANTIC_KEYFRAMES
          ? {
              trust: 'untrusted_web_content' as const,
              document_epoch: epoch,
              samples: sanitizedSamples,
              keyframes: sanitizedKeyframes,
              requires_human_confirmation: true,
            }
          : undefined
      const validCssEntries =
        elemCount > 0 && s.cssDiffPatch?.entries?.length
          ? s.cssDiffPatch.entries.filter(
              (entry) =>
                entry.ref_index >= 1 &&
                entry.ref_index <= elemCount &&
                s.pickedElements[entry.ref_index - 1]?.css_selector === entry.selector,
            )
          : []
      const cleanElements = s.pickedElements.map((el) =>
        stripNullishOptionals({
          ...el,
          trust: 'untrusted_web_content' as const,
          requires_human_confirmation: true,
        }),
      )
      const cleanCssDiffs =
        s.cssDiffPatch && validCssEntries.length > 0
          ? stripNullishOptionals({
              ...s.cssDiffPatch,
              entries: validCssEntries,
              trust: 'untrusted_web_content' as const,
              requires_human_confirmation: true,
            })
          : undefined

      const makeWireBundle = (strokes: BrushStroke[]): MultiElementAnnotationBundle => ({
        trust: 'untrusted_web_content',
        document_epoch: epoch,
        elements: cleanElements,
        ...(cleanCssDiffs ? { css_diffs: cleanCssDiffs } : {}),
        ...(validBrush ? { brush: { ...validBrush, strokes } } : {}),
        ...(validTrace ? { cursor_trace: validTrace } : {}),
        requires_human_confirmation: true,
      })

      const fittedStrokes = validBrush
        ? fitBrushStrokesToWireBudget(
            (strokes) => ({
              op: 'submit_visual_annotation_bundle',
              session_id: sessionId,
              bundle: makeWireBundle(strokes),
              human_confirmed: true,
            }),
            validBrush.strokes,
          )
        : []
      const bundle = makeWireBundle(fittedStrokes)

      const client = s.client
      inFlightSubmit = true
      set({ visualSubmitting: true, visualError: null } as Partial<T>)
      const submitOnce = async (wireBundle: MultiElementAnnotationBundle) => {
        const res = await client.command({
          op: 'submit_visual_annotation_bundle',
          session_id: sessionId,
          bundle: wireBundle,
          human_confirmed: true,
        })
        if (get().client !== client) return false
        if (res.op !== 'visual_annotation_bundle_accepted') return false
        set({
          lastVisualBundleAccepted: {
            sessionId: res.session_id,
            documentEpoch: res.document_epoch,
            elementCount: res.element_count,
          },
          visualError: null,
        } as Partial<T>)
        return true
      }
      try {
        return await submitOnce(bundle)
      } catch (err) {
        if (get().client !== client) return false
        const pe = normalizeProtocolError(err)
        // Same-epoch brush frame digest race: re-capture & re-verify current frame digest and retry once.
        if (pe.code === 'conflict' && validBrush) {
          const host = get() as unknown as {
            browserFrame?: { frame_id: FrameId; png_byte_len: number } | null
            captureBrowserFrame?: (sid: SessionId) => Promise<{ frame_id: FrameId; png_byte_len: number } | null>
            fetchBrowserFrameBlob?: (sid: SessionId, f: { frame_id: FrameId; png_byte_len: number }) => Promise<string | null>
          }
          const captured = (await host.captureBrowserFrame?.(sessionId)) ?? host.browserFrame ?? null
          if (
            get().client === client &&
            captured &&
            captured.frame_id.document_epoch === epoch
          ) {
            if (captured.png_byte_len > 0) {
              await host.fetchBrowserFrameBlob?.(sessionId, captured)
            }
            const refreshedRef = get().brushScreenshotRef
            if (get().client === client && refreshedRef && isValidSha256Hex(refreshedRef)) {
              const retryBundle: MultiElementAnnotationBundle = {
                ...bundle,
                brush: { ...validBrush, screenshot_ref: refreshedRef, strokes: fittedStrokes },
              }
              try {
                return await submitOnce(retryBundle)
              } catch (retryErr) {
                if (get().client === client) {
                  set({ visualError: normalizeProtocolError(retryErr) } as Partial<T>)
                }
                return false
              }
            }
          }
        }
        if (get().client === client) {
          set({ visualError: pe } as Partial<T>)
        }
        return false
      } finally {
        inFlightSubmit = false
        set({ visualSubmitting: false } as Partial<T>)
      }
    },

    clearVisualError: () => set({ visualError: null } as Partial<T>),

    resetVisualOverlayTransient: () => {
      reqSeq += 1
      inFlightPick = false
      inFlightCss = false
      inFlightSubmit = false
      set({ visualSubmitting: false, visualBusy: false, visualError: null } as Partial<T>)
    },

    resetVisualOverlayState: () => {
      reqSeq += 1
      inFlightPick = false
      inFlightCss = false
      inFlightSubmit = false
      cursorWindowOffsetMs = 0
      const patch: Partial<VisualOverlaySlice> = {
        visualDocumentEpoch: null,
        pickedElements: [],
        cssDiffPatch: null,
        cssStaleEpochWarning: false,
        brushStrokes: [],
        brushScreenshotRef: null,
        cursorSamples: [],
        cursorKeyframes: [],
        visualSubmitting: false,
        visualBusy: false,
        visualError: null,
        lastVisualBundleAccepted: null,
      }
      set(patch as Partial<T>)
    },
  }
}
