// Unified Projects + Bound Workspaces view model for sidebar and ProjectsView (D28-2 + D39-4).
// Strictly enforces W2-R2 #5 (A2b): never exposes raw scope_id / dir- / git- hashes in display names.
import type {
  BotId,
  ProjectEntry,
  SessionSummary,
  WorkspaceScopeId,
  WorkspaceSetView,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import type { ProjectsSortMode } from '@/stores/w3Types'
import {
  readableWorkspaceDisplayName,
  readableWorkspaceName,
  type BoundWorkspaceScope,
} from './workspaceScope'

export interface ScopeSessionStats {
  activeSessionCount: number
  runningCount: number
  needsYouCount: number
  lastActiveAtMs: number
}

export const EMPTY_SCOPE_SESSION_STATS: ScopeSessionStats = Object.freeze({
  activeSessionCount: 0,
  runningCount: 0,
  needsYouCount: 0,
  lastActiveAtMs: 0,
})

/**
 * Single-pass O(S) session stats aggregation per WorkspaceScopeId.
 * Strictly excludes archived sessions (`sess.archived === true`).
 */
export function buildSessionStatsByScope(
  sessions: readonly SessionSummary[],
): Map<WorkspaceScopeId, ScopeSessionStats> {
  const map = new Map<WorkspaceScopeId, ScopeSessionStats>()
  for (const sess of sessions) {
    if (sess.archived === true || sess.workspace.kind === 'unbound') continue
    const sid = sess.workspace.scope_id
    const prev = map.get(sid)
    if (prev) {
      prev.activeSessionCount += 1
      if (sess.is_running) prev.runningCount += 1
      if (sess.has_needs_you) prev.needsYouCount += 1
      if (sess.updated_at_ms > prev.lastActiveAtMs) {
        prev.lastActiveAtMs = sess.updated_at_ms
      }
    } else {
      map.set(sid, {
        activeSessionCount: 1,
        runningCount: sess.is_running ? 1 : 0,
        needsYouCount: sess.has_needs_you ? 1 : 0,
        lastActiveAtMs: sess.updated_at_ms,
      })
    }
  }
  return map
}

export function normalizeProjectTitleKey(title: string): string {
  return title.trim().toLowerCase()
}

export function formatScopeShortFingerprint(scopeId: string): string {
  return `#${scopeId.slice(-6)}`
}

export function buildDuplicateTitleCounts(titles: readonly string[]): Map<string, number> {
  const counts = new Map<string, number>()
  for (const title of titles) {
    const key = normalizeProjectTitleKey(title)
    if (!key) continue
    counts.set(key, (counts.get(key) ?? 0) + 1)
  }
  return counts
}

export function matchesScopeShortFingerprint(
  scopeId: string | null | undefined,
  normalizedQuery: string,
): boolean {
  if (!scopeId || !normalizedQuery) return false
  const fp = formatScopeShortFingerprint(scopeId).toLowerCase()
  if (normalizedQuery.startsWith('#')) {
    return fp.includes(normalizedQuery)
  }
  return normalizedQuery.length >= 3 && fp.slice(1).includes(normalizedQuery)
}

export interface SavedProjectSearchInput {
  displayTitle: string
  wsFallbackName: string
  branch: string | null
  rulesMarkdown: string
  defaultBotName: string | null
  kind: 'git_repo' | 'directory' | 'plain_folder'
  kindLabel?: string
  scopeId: string | null
}

export function matchesSavedProjectSearch(
  input: SavedProjectSearchInput,
  rawQuery: string,
): boolean {
  const q = rawQuery.trim().toLowerCase()
  if (!q) return true
  const kindToken = input.kind === 'git_repo' ? 'git' : 'folder'
  if (
    input.displayTitle.toLowerCase().includes(q) ||
    input.wsFallbackName.toLowerCase().includes(q) ||
    (input.branch ?? '').toLowerCase().includes(q) ||
    input.rulesMarkdown.toLowerCase().includes(q) ||
    (input.defaultBotName ?? '').toLowerCase().includes(q) ||
    kindToken.includes(q) ||
    (input.kindLabel ?? '').toLowerCase().includes(q)
  ) {
    return true
  }
  return matchesScopeShortFingerprint(input.scopeId, q)
}

export interface BoundWorkspaceSearchInput {
  displayName: string
  branch: string | null
  kind: 'git_repo' | 'directory'
  kindLabel?: string
  scopeId: string
}

export function matchesBoundWorkspaceSearch(
  input: BoundWorkspaceSearchInput,
  rawQuery: string,
): boolean {
  const q = rawQuery.trim().toLowerCase()
  if (!q) return true
  const kindToken = input.kind === 'git_repo' ? 'git' : 'folder'
  if (
    input.displayName.toLowerCase().includes(q) ||
    (input.branch ?? '').toLowerCase().includes(q) ||
    kindToken.includes(q) ||
    (input.kindLabel ?? '').toLowerCase().includes(q)
  ) {
    return true
  }
  return matchesScopeShortFingerprint(input.scopeId, q)
}

export function matchesWorkspaceSetSearch(
  wsSet: WorkspaceSetView,
  boundScopeNameMap: ReadonlyMap<string, string>,
  rawQuery: string,
): boolean {
  const q = rawQuery.trim().toLowerCase()
  if (!q) return true
  if (wsSet.display_name.toLowerCase().includes(q)) return true
  const primaryName = boundScopeNameMap.get(wsSet.primary_scope_id) ?? ''
  if (primaryName.toLowerCase().includes(q)) return true
  for (const root of wsSet.linked_roots ?? []) {
    if (root.alias.toLowerCase().includes(q)) return true
    const linkedName = boundScopeNameMap.get(root.workspace_scope_id) ?? root.display_name ?? ''
    if (linkedName.toLowerCase().includes(q)) return true
  }
  return false
}

export interface SortableSavedProjectLike {
  displayTitle: string
  pinned: boolean
  activeSessionCount: number
  runningCount: number
  needsYouCount: number
  recencyMs: number
}

export function sortSavedProjectItems<T extends SortableSavedProjectLike>(
  items: readonly T[],
  sortMode: ProjectsSortMode,
): T[] {
  const copy = [...items]
  if (sortMode === 'name') {
    copy.sort(
      (a, b) =>
        a.displayTitle.localeCompare(b.displayTitle, undefined, { sensitivity: 'base' }) ||
        b.recencyMs - a.recencyMs,
    )
    return copy
  }
  if (sortMode === 'sessions') {
    copy.sort(
      (a, b) =>
        b.activeSessionCount - a.activeSessionCount ||
        b.recencyMs - a.recencyMs ||
        a.displayTitle.localeCompare(b.displayTitle, undefined, { sensitivity: 'base' }),
    )
    return copy
  }
  // 'recent': recency desc with locale-aware title tie-breaker
  copy.sort(
    (a, b) =>
      b.recencyMs - a.recencyMs ||
      a.displayTitle.localeCompare(b.displayTitle, undefined, { sensitivity: 'base' }),
  )
  return copy
}

export type SavedProjectFlatRow<T> =
  | { kind: 'group_header'; group: 'pinned_active' | 'all'; count: number }
  | { kind: 'item'; item: T }

/**
 * Builds the flat render list for the Saved Projects tab.
 * In `recent` sort mode, when at least one project is pinned or has active running/needs-you sessions,
 * partitions into `pinned_active` (pinned first, then recency desc) and `all` (recency desc).
 */
export function buildSavedProjectFlatRows<T extends SortableSavedProjectLike>(
  items: readonly T[],
  sortMode: ProjectsSortMode,
): SavedProjectFlatRow<T>[] {
  if (sortMode !== 'recent') {
    return sortSavedProjectItems(items, sortMode).map((item) => ({ kind: 'item', item }))
  }
  const pinnedActive: T[] = []
  const rest: T[] = []
  for (const item of items) {
    if (item.pinned || item.runningCount > 0 || item.needsYouCount > 0) {
      pinnedActive.push(item)
    } else {
      rest.push(item)
    }
  }
  if (pinnedActive.length === 0) {
    return sortSavedProjectItems(rest, 'recent').map((item) => ({ kind: 'item', item }))
  }
  pinnedActive.sort(
    (a, b) =>
      Number(b.pinned) - Number(a.pinned) ||
      b.recencyMs - a.recencyMs ||
      a.displayTitle.localeCompare(b.displayTitle, undefined, { sensitivity: 'base' }),
  )
  const sortedRest = sortSavedProjectItems(rest, 'recent')
  const rows: SavedProjectFlatRow<T>[] = [
    { kind: 'group_header', group: 'pinned_active', count: pinnedActive.length },
    ...pinnedActive.map((item): SavedProjectFlatRow<T> => ({ kind: 'item', item })),
  ]
  if (sortedRest.length > 0) {
    rows.push({ kind: 'group_header', group: 'all', count: sortedRest.length })
    for (const item of sortedRest) {
      rows.push({ kind: 'item', item })
    }
  }
  return rows
}

export interface SortableBoundWorkspaceLike {
  displayName: string
  activeSessionCount: number
  lastActiveAtMs: number
}

export function sortBoundWorkspaceItems<T extends SortableBoundWorkspaceLike>(
  items: readonly T[],
  sortMode: ProjectsSortMode,
): T[] {
  const copy = [...items]
  if (sortMode === 'name') {
    copy.sort(
      (a, b) =>
        a.displayName.localeCompare(b.displayName, undefined, { sensitivity: 'base' }) ||
        b.lastActiveAtMs - a.lastActiveAtMs,
    )
    return copy
  }
  if (sortMode === 'sessions') {
    copy.sort(
      (a, b) =>
        b.activeSessionCount - a.activeSessionCount ||
        b.lastActiveAtMs - a.lastActiveAtMs ||
        a.displayName.localeCompare(b.displayName, undefined, { sensitivity: 'base' }),
    )
    return copy
  }
  copy.sort(
    (a, b) =>
      b.lastActiveAtMs - a.lastActiveAtMs ||
      a.displayName.localeCompare(b.displayName, undefined, { sensitivity: 'base' }),
  )
  return copy
}

export function formatRelativeActivityTime(
  timestampMs: number,
  nowMs: number,
  locale: string,
): string | null {
  if (!Number.isFinite(timestampMs) || timestampMs <= 0) return null
  const diffSec = Math.max(0, Math.floor((nowMs - timestampMs) / 1000))
  try {
    const rtf = new Intl.RelativeTimeFormat(locale || 'en', { numeric: 'auto', style: 'narrow' })
    if (diffSec < 60) return rtf.format(0, 'second')
    const mins = Math.floor(diffSec / 60)
    if (mins < 60) return rtf.format(-mins, 'minute')
    const hours = Math.floor(mins / 60)
    if (hours < 24) return rtf.format(-hours, 'hour')
    const days = Math.floor(hours / 24)
    if (days < 30) return rtf.format(-days, 'day')
    const months = Math.floor(days / 30)
    if (months < 12) return rtf.format(-months, 'month')
    return rtf.format(-Math.floor(days / 365), 'year')
  } catch {
    if (diffSec < 60) return '<1m'
    const mins = Math.floor(diffSec / 60)
    if (mins < 60) return `${mins}m`
    const hours = Math.floor(mins / 60)
    if (hours < 24) return `${hours}h`
    return `${Math.floor(hours / 24)}d`
  }
}

export interface UnifiedProjectItem {
  scopeId: WorkspaceScopeId
  source: 'project' | 'bound_workspace'
  project: ProjectEntry | null
  workspace: BoundWorkspaceScope
  displayName: string
  kind: 'git_repo' | 'directory'
  branch: string | null
  dirtyCount: number
  pinned: boolean
  defaultBotId: BotId | null
  linkedSessionCount: number
  worktreeCount: number
}

export function buildUnifiedProjectItems(
  projects: readonly ProjectEntry[],
  boundWorkspaces: readonly BoundWorkspaceScope[],
  sessions: readonly SessionSummary[],
  worktreesByScope: Readonly<Record<string, WorktreeSummary[] | undefined>>,
  fallbackLabel: string,
): UnifiedProjectItem[] {
  const boundByScope = new Map<WorkspaceScopeId, BoundWorkspaceScope>()
  for (const ws of boundWorkspaces) {
    boundByScope.set(ws.scope_id, ws)
  }

  const sessionCountByScope = new Map<WorkspaceScopeId, number>()
  for (const sess of sessions) {
    if (sess.workspace.kind === 'unbound') continue
    const sid = sess.workspace.scope_id
    sessionCountByScope.set(sid, (sessionCountByScope.get(sid) ?? 0) + 1)
  }

  const seen = new Set<WorkspaceScopeId>()
  const out: UnifiedProjectItem[] = []

  const sortedProjects = [...projects]
    .filter((p) => !p.archived && p.workspace.kind !== 'unbound')
    .sort((a, b) => {
      if (a.pinned !== b.pinned) return a.pinned ? -1 : 1
      return b.updated_at_ms - a.updated_at_ms
    })

  for (const proj of sortedProjects) {
    if (proj.workspace.kind === 'unbound') continue
    const scopeId = proj.workspace.scope_id
    if (seen.has(scopeId)) continue
    seen.add(scopeId)

    const liveWs = boundByScope.get(scopeId) ?? proj.workspace
    const fallbackName = readableWorkspaceName(liveWs, fallbackLabel)
    const displayName = readableWorkspaceDisplayName(proj.display_name, fallbackName)

    out.push({
      scopeId,
      source: 'project',
      project: proj,
      workspace: liveWs,
      displayName,
      kind: liveWs.kind,
      branch: liveWs.kind === 'git_repo' ? (liveWs.branch ?? null) : null,
      dirtyCount: liveWs.kind === 'git_repo' ? liveWs.dirty_count : 0,
      pinned: proj.pinned,
      defaultBotId: proj.default_bot_id ?? null,
      linkedSessionCount: sessionCountByScope.get(scopeId) ?? 0,
      worktreeCount: worktreesByScope[scopeId]?.length ?? 0,
    })
  }

  for (const ws of boundWorkspaces) {
    if (seen.has(ws.scope_id)) continue
    seen.add(ws.scope_id)

    out.push({
      scopeId: ws.scope_id,
      source: 'bound_workspace',
      project: null,
      workspace: ws,
      displayName: readableWorkspaceName(ws, fallbackLabel),
      kind: ws.kind,
      branch: ws.kind === 'git_repo' ? (ws.branch ?? null) : null,
      dirtyCount: ws.kind === 'git_repo' ? ws.dirty_count : 0,
      pinned: false,
      defaultBotId: null,
      linkedSessionCount: sessionCountByScope.get(ws.scope_id) ?? 0,
      worktreeCount: worktreesByScope[ws.scope_id]?.length ?? 0,
    })
  }

  return out
}

export function countUnifiedProjects(
  projects: readonly ProjectEntry[],
  boundWorkspaces: readonly BoundWorkspaceScope[],
): number {
  const seen = new Set<WorkspaceScopeId>()
  for (const proj of projects) {
    if (!proj.archived && proj.workspace.kind !== 'unbound') {
      seen.add(proj.workspace.scope_id)
    }
  }
  for (const ws of boundWorkspaces) {
    seen.add(ws.scope_id)
  }
  return seen.size
}

export function buildProjectDisplayNameMap(
  unifiedProjects: readonly UnifiedProjectItem[],
  projects: readonly ProjectEntry[],
  fallbackLabel: string,
): Map<string, string> {
  const map = new Map<string, string>()
  for (const item of unifiedProjects) {
    map.set(item.scopeId, item.displayName)
  }
  for (const p of projects) {
    if (p.workspace.kind !== 'unbound' && !map.has(p.workspace.scope_id)) {
      map.set(
        p.workspace.scope_id,
        readableWorkspaceDisplayName(p.display_name, readableWorkspaceName(p.workspace, fallbackLabel)),
      )
    }
  }
  return map
}
