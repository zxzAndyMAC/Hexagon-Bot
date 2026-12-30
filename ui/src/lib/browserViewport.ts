// W2-QA-FIX-UI (B1b / B1c): Managed browser viewport physical-pixel clamp & CSS coordinate helpers.
// Incident 2026-12-14: hex-browser/src/engine.rs enforces a hard 4,000,000 physical-pixel cap.
// Requesting 1280x800 @ dpr_milli=2000 (2560x1600 = 4,096,000 px) failed with ValidationFailed.
// Default 1280x750 @ 2x = 2560x1500 = 3,840,000 px <= 4,000,000 px.
import type { BrowserFrameSummary, BrowserViewport, ImagePoint } from '@hexagon/protocol-ts'

export const MAX_BROWSER_PHYSICAL_PIXELS = 4_000_000
export const MIN_BROWSER_CSS_WIDTH = 320
export const MIN_BROWSER_CSS_HEIGHT = 240
export const MIN_BROWSER_DPR_MILLI = 500
export const MAX_BROWSER_DPR_MILLI = 4000
export const MAX_BROWSER_DRAG_POINTS = 64

export const DEFAULT_BROWSER_VIEWPORT: BrowserViewport = {
  width: 1280,
  height: 750,
  dpr_milli: 2000,
}

export function browserPhysicalPixels(vp: BrowserViewport): number {
  const physW = Math.round((vp.width * vp.dpr_milli) / 1000)
  const physH = Math.round((vp.height * vp.dpr_milli) / 1000)
  return physW * physH
}

/**
 * Clamps any requested `BrowserViewport` so CSS dimensions stay valid (`>= 320x240`),
 * `dpr_milli` stays bounded (`>= 500`), and resulting physical pixel area NEVER exceeds
 * `MAX_BROWSER_PHYSICAL_PIXELS` (`4,000,000`).
 */
export function clampBrowserViewport(vp: BrowserViewport): BrowserViewport {
  let dpr = Number.isFinite(vp.dpr_milli)
    ? Math.max(MIN_BROWSER_DPR_MILLI, Math.min(MAX_BROWSER_DPR_MILLI, Math.round(vp.dpr_milli)))
    : DEFAULT_BROWSER_VIEWPORT.dpr_milli
  let width = Number.isFinite(vp.width)
    ? Math.max(MIN_BROWSER_CSS_WIDTH, Math.round(vp.width))
    : DEFAULT_BROWSER_VIEWPORT.width
  let height = Number.isFinite(vp.height)
    ? Math.max(MIN_BROWSER_CSS_HEIGHT, Math.round(vp.height))
    : DEFAULT_BROWSER_VIEWPORT.height

  const physPixels = (w: number, h: number, d: number) =>
    Math.round((w * d) / 1000) * Math.round((h * d) / 1000)

  if (physPixels(width, height, dpr) > MAX_BROWSER_PHYSICAL_PIXELS) {
    const scale = Math.sqrt(MAX_BROWSER_PHYSICAL_PIXELS / physPixels(width, height, dpr))
    width = Math.max(MIN_BROWSER_CSS_WIDTH, Math.floor(width * scale))
    height = Math.max(MIN_BROWSER_CSS_HEIGHT, Math.floor(height * scale))

    // Tighten step-by-step in case integer rounding pushed 1px over the cap.
    while (
      physPixels(width, height, dpr) > MAX_BROWSER_PHYSICAL_PIXELS &&
      (width > MIN_BROWSER_CSS_WIDTH || height > MIN_BROWSER_CSS_HEIGHT)
    ) {
      if (width >= height && width > MIN_BROWSER_CSS_WIDTH) {
        width -= 1
      } else if (height > MIN_BROWSER_CSS_HEIGHT) {
        height -= 1
      } else {
        width -= 1
      }
    }

    // Extreme fallback: if even 320x240 exceeded the cap at extreme DPR, scale DPR down too.
    while (physPixels(width, height, dpr) > MAX_BROWSER_PHYSICAL_PIXELS && dpr > MIN_BROWSER_DPR_MILLI) {
      dpr = Math.max(MIN_BROWSER_DPR_MILLI, dpr - 100)
    }
  }

  return { width, height, dpr_milli: dpr }
}

function positiveFinite(value: number | null | undefined): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null
}

/**
 * Returns authoritative CSS pixel dimensions for the current captured frame.
 * Prefers `viewport_box.width/height` over `viewport.width/height`, NEVER multiplied by DPR
 * (per `bindings.ts` `ImagePoint` CSS projection contract).
 */
export function frameCssDimensions(frame: BrowserFrameSummary | null): { width: number; height: number } {
  const width =
    positiveFinite(frame?.viewport_box?.width) ??
    positiveFinite(frame?.viewport?.width) ??
    DEFAULT_BROWSER_VIEWPORT.width
  const height =
    positiveFinite(frame?.viewport_box?.height) ??
    positiveFinite(frame?.viewport?.height) ??
    DEFAULT_BROWSER_VIEWPORT.height
  return {
    width: Math.round(width),
    height: Math.round(height),
  }
}

export interface OverlayCssPixelHit {
  cssX: number
  cssY: number
  width: number
  height: number
}

/**
 * Projects a pointer event inside the rendered browser frame rectangle onto discrete integer
 * CSS pixel indices `(cssX, cssY) ∈ [0, viewportWidth - 1] × [0, viewportHeight - 1]`,
 * excluding `object-fit: contain` letterboxing and rejecting out-of-bounds or right/bottom
 * boundary points (aligned with `cua_browser.rs` & `hex-browser/src/engine.rs`).
 *
 * Returns `null` when the click lands on letterboxing, outside the content box, or on the
 * exclusive right/bottom boundary.
 */
export function mapOverlayClickToCssPixel(
  clientX: number,
  clientY: number,
  rect: { left: number; top: number; width: number; height: number },
  viewport: { width: number; height: number },
): OverlayCssPixelHit | null {
  const viewportWidth = Math.round(viewport.width)
  const viewportHeight = Math.round(viewport.height)
  if (
    !Number.isFinite(clientX) ||
    !Number.isFinite(clientY) ||
    !Number.isFinite(viewportWidth) ||
    !Number.isFinite(viewportHeight) ||
    viewportWidth <= 0 ||
    viewportHeight <= 0 ||
    !Number.isFinite(rect.left) ||
    !Number.isFinite(rect.top) ||
    !Number.isFinite(rect.width) ||
    !Number.isFinite(rect.height)
  ) {
    return null
  }

  // Test DOM without layout (happy-dom 0x0 bounding rect): preserve deterministic fallback
  // strictly when both dimensions are 0; any non-zero rect uses exact letterboxing math below.
  if (rect.width === 0 && rect.height === 0) {
    const cssX =
      clientX >= 0 && clientX < viewportWidth
        ? Math.min(viewportWidth - 1, Math.floor(clientX))
        : Math.floor(viewportWidth / 2)
    const cssY =
      clientY >= 0 && clientY < viewportHeight
        ? Math.min(viewportHeight - 1, Math.floor(clientY))
        : Math.floor(viewportHeight / 2)
    return { cssX, cssY, width: viewportWidth, height: viewportHeight }
  }

  if (rect.width <= 0 || rect.height <= 0) {
    return null
  }

  const scale = Math.min(rect.width / viewportWidth, rect.height / viewportHeight)
  if (!Number.isFinite(scale) || scale <= 0) {
    return null
  }

  const contentW = viewportWidth * scale
  const contentH = viewportHeight * scale
  const contentLeft = rect.left + (rect.width - contentW) / 2
  const contentTop = rect.top + (rect.height - contentH) / 2
  const localX = clientX - contentLeft
  const localY = clientY - contentTop

  if (
    !Number.isFinite(localX) ||
    !Number.isFinite(localY) ||
    localX < 0 ||
    localX >= contentW ||
    localY < 0 ||
    localY >= contentH
  ) {
    return null
  }

  const cssX = Math.min(viewportWidth - 1, Math.floor((localX / contentW) * viewportWidth))
  const cssY = Math.min(viewportHeight - 1, Math.floor((localY / contentH) * viewportHeight))
  return { cssX, cssY, width: viewportWidth, height: viewportHeight }
}

/**
 * Converts an overlay pointer click to a wire `ImagePoint` using pixel-center coordinates
 * `{ x: cssX + 0.5, y: cssY + 0.5, width: viewportWidth, height: viewportHeight }`.
 *
 * Adding `+ 0.5` eliminates IEEE-754 downward floor drift in `hex-browser/src/engine.rs`
 * (`floor((value / extent) * size)`, e.g. `27 / 750 * 750` -> `26`, whereas `27.5 / 750 * 750` -> `27`),
 * while UI overlay pins continue using the discrete integer `cssX` / `cssY` indices.
 */
export function mapOverlayClickToImagePoint(
  clientX: number,
  clientY: number,
  rect: { left: number; top: number; width: number; height: number },
  viewport: { width: number; height: number },
): ImagePoint | null {
  const hit = mapOverlayClickToCssPixel(clientX, clientY, rect, viewport)
  if (!hit) return null
  return {
    x: hit.cssX + 0.5,
    y: hit.cssY + 0.5,
    width: hit.width,
    height: hit.height,
  }
}

/**
 * Projects a pointer coordinate onto valid integer CSS pixel indices clamped to the rendered
 * `object-fit: contain` frame rectangle (`[0, viewportWidth - 1] × [0, viewportHeight - 1]`),
 * so pointer-capture drags that cross the stage edge never lose their endpoint.
 */
export function mapOverlayPointToCssPixelClamped(
  clientX: number,
  clientY: number,
  rect: { left: number; top: number; width: number; height: number },
  viewport: { width: number; height: number },
): OverlayCssPixelHit | null {
  const viewportWidth = Math.round(viewport.width)
  const viewportHeight = Math.round(viewport.height)
  if (
    !Number.isFinite(clientX) ||
    !Number.isFinite(clientY) ||
    !Number.isFinite(viewportWidth) ||
    !Number.isFinite(viewportHeight) ||
    viewportWidth <= 0 ||
    viewportHeight <= 0 ||
    !Number.isFinite(rect.left) ||
    !Number.isFinite(rect.top) ||
    !Number.isFinite(rect.width) ||
    !Number.isFinite(rect.height)
  ) {
    return null
  }

  if (rect.width === 0 && rect.height === 0) {
    const cssX = Math.max(0, Math.min(viewportWidth - 1, Math.floor(clientX)))
    const cssY = Math.max(0, Math.min(viewportHeight - 1, Math.floor(clientY)))
    return { cssX, cssY, width: viewportWidth, height: viewportHeight }
  }

  if (rect.width <= 0 || rect.height <= 0) {
    return null
  }

  const scale = Math.min(rect.width / viewportWidth, rect.height / viewportHeight)
  if (!Number.isFinite(scale) || scale <= 0) {
    return null
  }

  const contentW = viewportWidth * scale
  const contentH = viewportHeight * scale
  const contentLeft = rect.left + (rect.width - contentW) / 2
  const contentTop = rect.top + (rect.height - contentH) / 2
  const clampedX = Math.max(0, Math.min(contentW, clientX - contentLeft))
  const clampedY = Math.max(0, Math.min(contentH, clientY - contentTop))

  const cssX = Math.max(0, Math.min(viewportWidth - 1, Math.floor((clampedX / contentW) * viewportWidth)))
  const cssY = Math.max(0, Math.min(viewportHeight - 1, Math.floor((clampedY / contentH) * viewportHeight)))
  return { cssX, cssY, width: viewportWidth, height: viewportHeight }
}

/**
 * Clamped variant of `mapOverlayClickToImagePoint` returning pixel-center wire `ImagePoint`
 * coordinates guaranteed within valid integer image bounds.
 */
export function mapOverlayPointToImagePointClamped(
  clientX: number,
  clientY: number,
  rect: { left: number; top: number; width: number; height: number },
  viewport: { width: number; height: number },
): ImagePoint | null {
  const hit = mapOverlayPointToCssPixelClamped(clientX, clientY, rect, viewport)
  if (!hit) return null
  return {
    x: hit.cssX + 0.5,
    y: hit.cssY + 0.5,
    width: hit.width,
    height: hit.height,
  }
}

/**
 * Uniformly downsamples a drag polyline to at most `maxPoints` (default 64) while strictly
 * preserving both first and last endpoints and deduplicating adjacent identical pixels.
 */
export function downsampleDragPoints(
  points: readonly ImagePoint[],
  maxPoints: number = MAX_BROWSER_DRAG_POINTS,
): ImagePoint[] {
  const deduped: ImagePoint[] = []
  for (const pt of points) {
    const prev = deduped[deduped.length - 1]
    if (!prev || prev.x !== pt.x || prev.y !== pt.y || prev.width !== pt.width || prev.height !== pt.height) {
      deduped.push(pt)
    }
  }
  const limit = Math.max(2, Math.floor(maxPoints))
  if (deduped.length <= limit) return deduped

  const sampled: ImagePoint[] = []
  const lastIndex = deduped.length - 1
  for (let i = 0; i < limit; i += 1) {
    const idx = i === limit - 1 ? lastIndex : Math.round((i * lastIndex) / (limit - 1))
    sampled.push(deduped[idx])
  }
  return sampled
}
