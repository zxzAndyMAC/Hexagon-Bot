// Unified Projects + Bound Workspaces view model for sidebar and ProjectsView (D28-2 + D39-4).
// Strictly enforces W2-R2 #5 (A2b): never exposes raw scope_id / dir- / git- hashes in display names.
import type {
  BotId,
  ProjectEntry,
  SessionSummary,
  WorkspaceScopeId,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import {
  readableWorkspaceDisplayName,
  readableWorkspaceName,
  type BoundWorkspaceScope,
} from './workspaceScope'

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
