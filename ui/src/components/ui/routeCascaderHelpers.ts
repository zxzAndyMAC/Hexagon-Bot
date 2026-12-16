// Pure model-list normalization and viewport-clamped portal geometry helpers for RouteTargetCascader.
import type { CSSProperties } from 'react'
import type { AgentBackendStatus, ModelDescriptor } from '@hexagon/protocol-ts'

export function normalizeBackendModels(backend: AgentBackendStatus): ModelDescriptor[] {
  if (backend.model_descriptors && backend.model_descriptors.length > 0) {
    return backend.model_descriptors
  }
  const ids = backend.available_models.length > 0 ? backend.available_models : ['default']
  return ids.map((id) => ({ id, display_name: id }))
}

export function isBackendReady(backend: AgentBackendStatus): boolean {
  return backend.ui_status?.primary !== 'not_installed'
}

export function formatContextShort(tokens: number | null | undefined): string | null {
  if (!tokens || !Number.isFinite(tokens) || tokens <= 0) return null
  if (tokens >= 1_000_000) {
    const m = tokens / 1_000_000
    return `${Number.isInteger(m) ? m : m.toFixed(1)}M`
  }
  return `${Math.round(tokens / 1000)}K`
}

export function computeCascaderPortalStyle(
  triggerEl: HTMLElement | null,
  preferredWidth = 600,
  estimatedHeight = 340,
  align: 'start' | 'end' = 'start',
): CSSProperties {
  const vw = typeof window !== 'undefined' && window.innerWidth > 0 ? window.innerWidth : 1280
  const vh = typeof window !== 'undefined' && window.innerHeight > 0 ? window.innerHeight : 800
  const margin = 12
  const width = Math.min(preferredWidth, Math.max(300, vw - margin * 2))

  if (!triggerEl) {
    return {
      position: 'fixed',
      top: margin,
      left: margin,
      width,
    }
  }

  const rect = triggerEl.getBoundingClientRect()
  const rawLeft = align === 'end' ? rect.right - width : rect.left
  const left = Math.max(margin, Math.min(rawLeft, vw - width - margin))

  const spaceBelow = vh - rect.bottom - margin
  const spaceAbove = rect.top - margin
  const openUpward = spaceBelow < estimatedHeight && spaceAbove > spaceBelow

  if (openUpward) {
    const bottom = Math.max(margin, vh - rect.top + 8)
    const maxHeight = Math.max(180, Math.min(estimatedHeight, vh - bottom - margin))
    return {
      position: 'fixed',
      left,
      bottom,
      width,
      maxHeight,
    }
  }

  const top = Math.max(margin, Math.min(rect.bottom + 8, vh - 180 - margin))
  const maxHeight = Math.max(180, Math.min(estimatedHeight, vh - top - margin))
  return {
    position: 'fixed',
    left,
    top,
    width,
    maxHeight,
  }
}
