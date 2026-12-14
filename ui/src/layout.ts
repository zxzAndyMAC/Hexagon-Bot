// Resizable pane constraints & drag/keyboard resolution for ResizeHandle (interaction §1, components B8).

export type DragEdge = 'none' | 'min' | 'max' | 'snap' | 'full'

export interface Limits {
  min: number
  max: number
  /** Snap-to-collapse threshold below min (e.g. min - 40px -> collapsed 56px rail). */
  snap?: number
  /** Width used when collapsed to icon rail. */
  collapsedWidth?: number
  /** Push past max threshold to enter full-width mode (e.g. sidecar). */
  push?: number
}

export interface DragResult {
  width: number
  collapsed: boolean
  full?: boolean
  edge: DragEdge
}

export const SIDEBAR_DEFAULT_WIDTH = 240
export const SIDEBAR_COLLAPSED_WIDTH = 56
export const SIDEBAR_LIMITS: Limits = {
  min: 200,
  max: 340,
  snap: 160,
  collapsedWidth: SIDEBAR_COLLAPSED_WIDTH,
}

export const SIDECAR_DEFAULT_WIDTH = 520
export const SIDECAR_MIN_WIDTH = 360

export function resolveDrag(rawWidth: number, limits: Limits): DragResult {
  if (limits.snap != null && rawWidth <= limits.snap) {
    return {
      width: limits.collapsedWidth ?? limits.min,
      collapsed: true,
      edge: 'snap',
    }
  }
  if (limits.push != null && rawWidth >= limits.push) {
    return {
      width: limits.max,
      collapsed: false,
      full: true,
      edge: 'full',
    }
  }
  if (rawWidth <= limits.min) {
    return { width: limits.min, collapsed: false, edge: 'min' }
  }
  if (rawWidth >= limits.max) {
    return { width: limits.max, collapsed: false, edge: 'max' }
  }
  return { width: Math.round(rawWidth), collapsed: false, edge: 'none' }
}

export function keyTarget(
  key: string,
  shift: boolean,
  current: number,
  min: number,
  max: number,
  direction: 1 | -1,
): number | null {
  const step = shift ? 64 : 16
  if (key === 'ArrowRight') {
    return Math.min(max, Math.max(min, Math.round(current + step * direction)))
  }
  if (key === 'ArrowLeft') {
    return Math.min(max, Math.max(min, Math.round(current - step * direction)))
  }
  if (key === 'Home') return min
  if (key === 'End') return max
  return null
}
