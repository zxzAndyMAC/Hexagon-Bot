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

export interface CascaderModelItem {
  backend: AgentBackendStatus
  model: ModelDescriptor
  key: string
}

export interface CascaderAgentGroup {
  groupKey: string
  primaryBackend: AgentBackendStatus
  backends: AgentBackendStatus[]
  models: CascaderModelItem[]
  isDirectGroup: boolean
  isDemo: boolean
}

function appendUniqueModels(
  target: CascaderModelItem[],
  seenKeys: Set<string>,
  backend: AgentBackendStatus,
): void {
  for (const model of normalizeBackendModels(backend)) {
    const key = `${backend.backend_id}:${model.id}`
    if (seenKeys.has(key)) continue
    seenKeys.add(key)
    target.push({ backend, model, key })
  }
}

/**
 * Orthogonal service-level grouping for RouteTargetCascader left column:
 * - CLI / ACP: 1 backend_id = 1 row (`groupKey = backend:${backend_id}`)
 * - Direct LLM: grouped by `(display_name.trim().toLowerCase(), brand_key ?? '')`
 *   separately inside Ready vs Unready buckets (never merging ready & unready)
 * - Offline Demo: separate bottom section, 1 backend_id = 1 row (`isDemo: true`)
 */
export function groupCascaderAgents(
  backends: readonly AgentBackendStatus[],
): CascaderAgentGroup[] {
  const readyCliGroups: CascaderAgentGroup[] = []
  const readyDirectGroups: CascaderAgentGroup[] = []
  const unreadyGroups: CascaderAgentGroup[] = []
  const demoGroups: CascaderAgentGroup[] = []

  const directGroupByKey = new Map<
    string,
    { group: CascaderAgentGroup; seenModelKeys: Set<string> }
  >()

  for (const backend of backends) {
    if (isDemoBackend(backend)) {
      const models: CascaderModelItem[] = []
      appendUniqueModels(models, new Set<string>(), backend)
      demoGroups.push({
        groupKey: `backend:${backend.backend_id}`,
        primaryBackend: backend,
        backends: [backend],
        models,
        isDirectGroup: false,
        isDemo: true,
      })
      continue
    }

    const ready = isBackendReady(backend)

    if (backend.kind === 'direct_llm') {
      const bucket = ready ? 'ready' : 'unready'
      const normalizedName = backend.display_name.trim().toLowerCase()
      const brand = backend.brand_key ?? ''
      const groupKey = `direct:${bucket}:${normalizedName}:${brand}`
      const existing = directGroupByKey.get(groupKey)
      if (existing) {
        existing.group.backends.push(backend)
        appendUniqueModels(existing.group.models, existing.seenModelKeys, backend)
      } else {
        const models: CascaderModelItem[] = []
        const seenModelKeys = new Set<string>()
        appendUniqueModels(models, seenModelKeys, backend)
        const group: CascaderAgentGroup = {
          groupKey,
          primaryBackend: backend,
          backends: [backend],
          models,
          isDirectGroup: true,
          isDemo: false,
        }
        directGroupByKey.set(groupKey, { group, seenModelKeys })
        if (ready) readyDirectGroups.push(group)
        else unreadyGroups.push(group)
      }
      continue
    }

    const models: CascaderModelItem[] = []
    appendUniqueModels(models, new Set<string>(), backend)
    const group: CascaderAgentGroup = {
      groupKey: `backend:${backend.backend_id}`,
      primaryBackend: backend,
      backends: [backend],
      models,
      isDirectGroup: false,
      isDemo: false,
    }
    if (ready) readyCliGroups.push(group)
    else unreadyGroups.push(group)
  }

  return [...readyCliGroups, ...readyDirectGroups, ...unreadyGroups, ...demoGroups]
}

/**
 * Preserves D72-4b fallback when `(backendId, modelId)` belongs to a group member
 * whose model catalog is currently empty/probing or does not yet include `modelId`.
 * Always binds the synthetic item to the exact matching member backend.
 */
export function getGroupModelsWithFallback(
  group: CascaderAgentGroup | null,
  backendId: string,
  modelId: string,
): CascaderModelItem[] {
  if (!group) return []
  if (!modelId || modelId === 'default') return group.models
  const matchedMember = group.backends.find((b) => b.backend_id === backendId)
  if (!matchedMember) return group.models
  const alreadyPresent = group.models.some(
    (it) => it.backend.backend_id === backendId && it.model.id === modelId,
  )
  if (alreadyPresent) return group.models

  const fallbackItem: CascaderModelItem = {
    backend: matchedMember,
    model: { id: modelId, display_name: modelId },
    key: `${matchedMember.backend_id}:${modelId}`,
  }
  const hasEmptyCatalog =
    matchedMember.available_models.length === 0 &&
    (!matchedMember.model_descriptors || matchedMember.model_descriptors.length === 0)
  if (
    hasEmptyCatalog &&
    group.backends.length === 1 &&
    group.models.length === 1 &&
    group.models[0].model.id === 'default'
  ) {
    return [fallbackItem]
  }
  return [fallbackItem, ...group.models]
}

export function formatContextShort(tokens: number | null | undefined): string | null {
  if (!tokens || !Number.isFinite(tokens) || tokens <= 0) return null
  if (tokens >= 1_000_000) {
    const m = tokens / 1_000_000
    return `${Number.isInteger(m) ? m : m.toFixed(1)}M`
  }
  return `${Math.round(tokens / 1000)}K`
}

const LAST_USED_MODEL_STORAGE_KEY = 'hexagon.cascader.lastModelByEngine.v1'

function readLastUsedModelMap(): Record<string, string> {
  if (typeof window === 'undefined') return {}
  try {
    const raw = window.localStorage.getItem(LAST_USED_MODEL_STORAGE_KEY)
    if (!raw) return {}
    const parsed: unknown = JSON.parse(raw)
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
    const out: Record<string, string> = {}
    for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
      if (typeof v === 'string' && v.trim()) out[k] = v
    }
    return out
  } catch {
    return {}
  }
}

export function readLastUsedModelForEngine(engineKey: string): string | null {
  if (!engineKey) return null
  return readLastUsedModelMap()[engineKey] ?? null
}

export function writeLastUsedModelForEngine(engineKey: string, modelId: string): void {
  if (!engineKey || !modelId || typeof window === 'undefined') return
  try {
    const map = readLastUsedModelMap()
    map[engineKey] = modelId
    window.localStorage.setItem(LAST_USED_MODEL_STORAGE_KEY, JSON.stringify(map))
  } catch {
    // Ignore storage quota or private-mode restrictions.
  }
}

export function resolveQuickSwitchModelItem(group: CascaderAgentGroup): CascaderModelItem | null {
  if (group.models.length === 0) return null
  const remembered =
    readLastUsedModelForEngine(group.primaryBackend.backend_id) ??
    readLastUsedModelForEngine(group.groupKey)
  if (remembered) {
    const match = group.models.find((it) => it.model.id === remembered)
    if (match) return match
  }
  return group.models[0] ?? null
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
