// Single-source-of-truth viewport-clamped fixed positioning for shell popovers (D36-2 / D40).
import type { CSSProperties } from 'react'

export function computeUpwardPopoverStyle(anchor: HTMLElement | null, width: number): CSSProperties | null {
  if (!anchor || typeof window === 'undefined') return null
  const rect = anchor.getBoundingClientRect()
  const vw = window.innerWidth
  const vh = window.innerHeight
  const margin = 10
  const safeW = Math.min(width, vw - margin * 2)
  const left = Math.max(margin, Math.min(rect.left, vw - safeW - margin))
  const bottom = Math.max(margin, Math.min(vh - rect.top + 8, vh - 80))
  return { position: 'fixed', left, bottom, width: safeW }
}

export function computeDownwardPopoverStyle(
  anchor: HTMLElement | null,
  width: number,
  alignRight = false,
): CSSProperties | null {
  if (!anchor || typeof window === 'undefined') return null
  const rect = anchor.getBoundingClientRect()
  const vw = window.innerWidth
  const vh = window.innerHeight
  const margin = 10
  const safeW = Math.min(width, vw - margin * 2)
  const rawLeft = alignRight ? rect.right - safeW : rect.left
  const left = Math.max(margin, Math.min(rawLeft, vw - safeW - margin))
  const top = Math.min(vh - 140, rect.bottom + 6)
  return { position: 'fixed', left, top, width: safeW }
}
