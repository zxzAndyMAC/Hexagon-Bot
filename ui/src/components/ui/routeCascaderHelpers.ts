// Pure model-list normalization and viewport-clamped portal geometry helpers for RouteTargetCascader.
import type { CSSProperties } from 'react'
import type { AgentBackendStatus, ModelDescriptor } from '@hexagon/protocol-ts'

export function normalizeBackendModels(backend: AgentBackendStatus): ModelDescriptor[] {
  const raw: ModelDescriptor[] =
    backend.model_descriptors && backend.model_descriptors.length > 0
      ? backend.model_descriptors
      : (backend.available_models.length > 0 ? backend.available_models : ['default']).map((id) => ({
          id,
          display_name: id,
        }))
  const seen = new Set<string>()
  const deduped: ModelDescriptor[] = []
  for (const mod of raw) {
    if (!mod.id || seen.has(mod.id)) continue
    seen.add(mod.id)
    deduped.push(mod)
  }
  return deduped
}

export function isDemoBackend(backend: AgentBackendStatus): boolean {
  if (backend.dispatch_readiness === 'ready_demo') return true
  const id = backend.backend_id.toLowerCase()
  return id === 'offline-demo' || id === 'offline/backup' || id === 'demo'
}

export function isDemoBackendId(
  backendId: string,
  backends?: readonly AgentBackendStatus[],
): boolean {
  const matched = backends?.find((b) => b.backend_id === backendId)
  if (matched) return isDemoBackend(matched)
  const id = backendId.toLowerCase()
  return id === 'offline-demo' || id === 'offline/backup' || id === 'demo'
}

export function isBackendReady(backend: AgentBackendStatus): boolean {
  if (isDemoBackend(backend)) return false
  if (
    backend.dispatch_readiness === 'ready_direct' ||
    backend.dispatch_readiness === 'ready_relay'
  ) {
    return true
  }
  if (
    backend.dispatch_readiness === 'needs_login' ||
    backend.dispatch_readiness === 'not_installed' ||
    backend.dispatch_readiness === 'quota_exhausted'
  ) {
    return false
  }
  return backend.ui_status?.primary === 'ready'
}

export function readinessMicroBadgeKey(backend: AgentBackendStatus): string | null {
  if (backend.dispatch_readiness === 'ready_demo' || isDemoBackend(backend)) {
    return 'engines.modeDemo'
  }
  if (backend.kind === 'direct_llm') return 'engines.filterApi'
  if (backend.dispatch_readiness === 'ready_direct' || backend.ui_status?.primary === 'ready') {
    return 'engines.modeDirect'
  }
  return null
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
  preferredHeight = 360,
  align: 'start' | 'end' = 'start',
): CSSProperties {
  const vw = typeof window !== 'undefined' && window.innerWidth > 0 ? window.innerWidth : 1280
  const vh = typeof window !== 'undefined' && window.innerHeight > 0 ? window.innerHeight : 800
  const margin = 12
  const width = Math.min(preferredWidth, Math.max(300, vw - margin * 2))
  const maxViewportH = Math.max(160, vh - margin * 2)

  if (!triggerEl) {
    const height = Math.min(maxViewportH, Math.max(220, Math.min(preferredHeight, maxViewportH)))
    return {
      position: 'fixed',
      top: margin,
      left: margin,
      width,
      height,
    }
  }

  const rect = triggerEl.getBoundingClientRect()
  const rawLeft = align === 'end' ? rect.right - width : rect.left
  const left = Math.max(margin, Math.min(rawLeft, vw - width - margin))

  const spaceBelow = vh - rect.bottom - margin
  const spaceAbove = rect.top - margin
  const openUpward = spaceBelow < preferredHeight && spaceAbove > spaceBelow

  if (openUpward) {
    const rawBottom = Math.max(margin, vh - rect.top + 8)
    const available = Math.max(0, vh - rawBottom - margin)
    const height = Math.min(maxViewportH, Math.max(220, Math.min(preferredHeight, available)))
    const bottom = Math.max(margin, Math.min(rawBottom, vh - height - margin))
    return {
      position: 'fixed',
      left,
      bottom,
      width,
      height,
    }
  }

  const rawTop = Math.max(margin, rect.bottom + 8)
  const available = Math.max(0, vh - rawTop - margin)
  const height = Math.min(maxViewportH, Math.max(220, Math.min(preferredHeight, available)))
  const top = Math.max(margin, Math.min(rawTop, vh - height - margin))
  return {
    position: 'fixed',
    left,
    top,
    width,
    height,
  }
}
