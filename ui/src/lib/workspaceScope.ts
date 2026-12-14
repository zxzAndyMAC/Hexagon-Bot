// Deterministic WorkspaceScope helpers aligned with hex-protocol:
// - git_repo:  scope_id = "git-<64 lowercase hex>", common_dir_hash = "<64 lowercase hex>"
// - directory: scope_id = "dir-<64 lowercase hex>", dir_hash = "<64 lowercase hex>"
//
// Trust boundary (W1W-DESKTOP msg_4207bc333f54):
// `makeDemoWorkspaceFromPath` is STRICTLY for `client.mode === 'demo'` offline preview & fixtures.
// Under `client.mode === 'tauri'`, only authoritative `WorkspaceScope` values previously returned
// by the daemon (`collectTrustedWorkspaces`) or `{ kind: 'unbound' }` may ever be dispatched.
import type {
  CanonicalSessionSnapshot,
  SessionId,
  SessionSummary,
  WorkspaceScope,
} from '@hexagon/protocol-ts'

export const WORKSPACE_SCOPE_ID_RE = /^(git|dir)-[0-9a-f]{64}$/
export const RAW_WORKSPACE_HASH_LABEL_RE = /^(git|dir)-[0-9a-f]{8,}$/i
export const SHA256_HEX_RE = /^[0-9a-f]{64}$/

export type BoundWorkspaceScope = Exclude<WorkspaceScope, { kind: 'unbound' }>

/**
 * Formats any raw workspace display_name string safely for UI surfaces.
 * Rejects empty strings and raw `git-<8+ hex>` / `dir-<8+ hex>` scope hashes so users
 * always see a clean folder/repository name or localized fallback label.
 */
export function readableWorkspaceDisplayName(
  rawDisplayName: string | null | undefined,
  fallbackLabel: string,
): string {
  const raw = (rawDisplayName ?? '').trim()
  if (!raw || RAW_WORKSPACE_HASH_LABEL_RE.test(raw)) {
    return fallbackLabel
  }
  const normalized = raw.replace(/\/+$/, '')
  if (!normalized || RAW_WORKSPACE_HASH_LABEL_RE.test(normalized)) {
    return fallbackLabel
  }
  const lastSegment = normalized.includes('/')
    ? (normalized.split('/').filter(Boolean).pop() ?? normalized)
    : normalized
  if (!lastSegment || RAW_WORKSPACE_HASH_LABEL_RE.test(lastSegment)) {
    return fallbackLabel
  }
  return lastSegment
}

/**
 * Unified workspace display-name resolver across ChatView, AppShell, CommandPalette,
 * BrowserCuaSidecar, GlobalSettingsDialog, and WorktreeGitHubPanel.
 */
export function readableWorkspaceName(
  workspace: BoundWorkspaceScope | { display_name?: string | null },
  fallbackLabel: string,
): string {
  return readableWorkspaceDisplayName(workspace.display_name, fallbackLabel)
}

/**
 * Deterministic 64-char lowercase hex digest for offline/demo workspace path binding ONLY.
 * Uses 8 independent 32-bit FNV-1a lanes so output always satisfies `^[0-9a-f]{64}$`.
 */
export function deriveHex64(input: string): string {
  let out = ''
  for (let lane = 0; lane < 8; lane += 1) {
    let h = (0x811c9dc5 ^ (lane * 0x9e3779b1)) >>> 0
    for (let i = 0; i < input.length; i += 1) {
      h ^= input.charCodeAt(i) + lane * 17
      h = Math.imul(h, 0x01000193) >>> 0
    }
    h ^= (h >>> 16) ^ (lane * 0x85ebca6b)
    h = Math.imul(h, 0xc2b2ae35) >>> 0
    h ^= h >>> 13
    out += (h >>> 0).toString(16).padStart(8, '0')
  }
  return out
}

export function isValidWorkspaceScopeId(scopeId: string): boolean {
  return WORKSPACE_SCOPE_ID_RE.test(scopeId)
}

export function isWorkspaceScope(value: unknown): value is WorkspaceScope {
  if (!value || typeof value !== 'object') return false
  const v = value as Record<string, unknown>
  if (v.kind === 'unbound') return true
  if (v.kind === 'git_repo') {
    return (
      typeof v.scope_id === 'string' &&
      WORKSPACE_SCOPE_ID_RE.test(v.scope_id) &&
      typeof v.common_dir_hash === 'string' &&
      SHA256_HEX_RE.test(v.common_dir_hash) &&
      typeof v.display_name === 'string' &&
      typeof v.dirty_count === 'number' &&
      Number.isFinite(v.dirty_count) &&
      (v.branch === undefined || v.branch === null || typeof v.branch === 'string')
    )
  }
  if (v.kind === 'directory') {
    return (
      typeof v.scope_id === 'string' &&
      WORKSPACE_SCOPE_ID_RE.test(v.scope_id) &&
      typeof v.dir_hash === 'string' &&
      SHA256_HEX_RE.test(v.dir_hash) &&
      typeof v.display_name === 'string'
    )
  }
  return false
}

export function isBoundWorkspaceScope(value: unknown): value is BoundWorkspaceScope {
  return isWorkspaceScope(value) && value.kind !== 'unbound'
}

export function dedupeBoundWorkspaces(workspaces: readonly WorkspaceScope[]): BoundWorkspaceScope[] {
  const byId = new Map<string, BoundWorkspaceScope>()
  for (const ws of workspaces) {
    if (ws.kind === 'unbound') continue
    byId.set(ws.scope_id, ws)
  }
  return [...byId.values()]
}

/** Demo-only workspace builder (MUST NEVER be sent over `TauriTransport`). */
export function makeDemoWorkspaceFromPath(rawPath: string): WorkspaceScope {
  const cleaned = rawPath.trim().replace(/\/+$/, '')
  const name = cleaned.split('/').filter(Boolean).pop() || 'workspace'
  const canonicalKey = cleaned || name
  const isGit = cleaned.includes('repo') || cleaned.includes('hexagon') || cleaned.includes('git')
  const hash = deriveHex64(`${isGit ? 'git_repo' : 'directory'}||${canonicalKey}`)
  if (isGit) {
    return {
      kind: 'git_repo',
      scope_id: `git-${hash}`,
      common_dir_hash: hash,
      display_name: name,
      branch: 'main',
      dirty_count: 0,
    }
  }
  return {
    kind: 'directory',
    scope_id: `dir-${hash}`,
    dir_hash: hash,
    display_name: name,
  }
}

export function isSameWorkspaceScope(a: WorkspaceScope, b: WorkspaceScope): boolean {
  if (a.kind !== b.kind) return false
  if (a.kind === 'unbound' && b.kind === 'unbound') return true
  if (a.kind === 'git_repo' && b.kind === 'git_repo') {
    return (
      a.scope_id === b.scope_id &&
      a.common_dir_hash === b.common_dir_hash &&
      a.display_name === b.display_name
    )
  }
  if (a.kind === 'directory' && b.kind === 'directory') {
    return (
      a.scope_id === b.scope_id &&
      a.dir_hash === b.dir_hash &&
      a.display_name === b.display_name
    )
  }
  return false
}

/** Collects deduplicated authoritative daemon-returned WorkspaceScopes from persisted bindings, sessions & snapshots. */
export function collectTrustedWorkspaces(
  sessions: SessionSummary[],
  snapshots: Record<SessionId, CanonicalSessionSnapshot>,
  boundWorkspaces: readonly WorkspaceScope[] = [],
): BoundWorkspaceScope[] {
  const byId = new Map<string, BoundWorkspaceScope>()
  const add = (ws: WorkspaceScope | undefined) => {
    if (!ws || ws.kind === 'unbound') return
    if (!byId.has(ws.scope_id)) {
      byId.set(ws.scope_id, ws)
    }
  }
  for (const ws of boundWorkspaces) {
    add(ws)
  }
  for (const s of sessions) {
    add(s.workspace)
  }
  for (const snap of Object.values(snapshots)) {
    add(snap.summary.workspace)
  }
  return [...byId.values()]
}

export function isTrustedDaemonWorkspace(
  workspace: WorkspaceScope,
  sessions: SessionSummary[],
  snapshots: Record<SessionId, CanonicalSessionSnapshot>,
  boundWorkspaces: readonly WorkspaceScope[] = [],
): boolean {
  if (workspace.kind === 'unbound') return true
  const trusted = collectTrustedWorkspaces(sessions, snapshots, boundWorkspaces)
  return trusted.some((t) => isSameWorkspaceScope(t, workspace))
}
