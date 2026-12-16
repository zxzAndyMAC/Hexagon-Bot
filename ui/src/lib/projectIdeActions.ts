// Fail-closed helpers for <= 1-click "Open Project in IDE / External Editor / Terminal".
// Strictly enforces crates/hex-desktop/src/files.rs ResolveWorkspaceTarget invariant:
// every (sessionId, scopeId) pair MUST reference a non-archived session bound to `scopeId`.
import type {
  SessionId,
  SessionSummary,
  SessionTarget,
  WorkspaceScope,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { isTrustedDaemonWorkspace } from '@/lib/workspaceScope'
import { normalizeProtocolError } from '@/transport'
import type { W3Slice, W3SliceHost } from '@/stores/w3Types'

const PREFERRED_EDITOR_LABELS: Record<string, string> = {
  cursor: 'Cursor',
  zed: 'Zed',
  vscode: 'VS Code',
}

export function formatPreferredEditorName(editor: string | null | undefined): string | null {
  if (!editor) return null
  return PREFERRED_EDITOR_LABELS[editor] ?? editor
}

export function findBoundNonArchivedSession(
  sessions: readonly SessionSummary[],
  activeSessionId: SessionId | null,
  scopeId: WorkspaceScopeId,
): SessionSummary | null {
  if (activeSessionId) {
    const active = sessions.find(
      (s) =>
        s.session_id === activeSessionId &&
        !s.archived &&
        s.workspace.kind !== 'unbound' &&
        s.workspace.scope_id === scopeId,
    )
    if (active) return active
  }

  let newest: SessionSummary | null = null
  for (const s of sessions) {
    if (s.archived || s.workspace.kind === 'unbound' || s.workspace.scope_id !== scopeId) continue
    if (!newest || s.updated_at_ms > newest.updated_at_ms) {
      newest = s
    }
  }
  return newest
}

function resolveAuthoritativeWorkspaceForScope<T extends W3Slice & W3SliceHost>(
  state: T,
  scopeId: WorkspaceScopeId,
): { workspace: WorkspaceScope | null; defaultBotId: string | null } {
  const bound = state.boundWorkspaces.find((ws) => ws.scope_id === scopeId)
  const activeProj = state.projects.find(
    (p) => !p.archived && p.workspace.kind !== 'unbound' && p.workspace.scope_id === scopeId,
  )
  const anyProj =
    activeProj ??
    state.projects.find((p) => p.workspace.kind !== 'unbound' && p.workspace.scope_id === scopeId)

  const workspace: WorkspaceScope | null =
    bound ?? (anyProj && anyProj.workspace.kind !== 'unbound' ? anyProj.workspace : null)

  return {
    workspace,
    defaultBotId: activeProj?.default_bot_id ?? anyProj?.default_bot_id ?? null,
  }
}

export interface ProjectIdeActionController {
  ensureBoundSessionForScope: (scopeId: WorkspaceScopeId) => Promise<SessionId | null>
  openProjectInBuiltinIde: (scopeId: WorkspaceScopeId) => Promise<boolean>
  openProjectInExternalEditor: (scopeId: WorkspaceScopeId) => Promise<boolean>
  openProjectInTerminal: (scopeId: WorkspaceScopeId) => Promise<boolean>
  resetTransient: () => void
}

export function createProjectIdeActionController<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): ProjectIdeActionController {
  const inFlightEnsureByScope = new Map<WorkspaceScopeId, Promise<SessionId | null>>()

  const ensureBoundSessionForScope = async (scopeId: WorkspaceScopeId): Promise<SessionId | null> => {
    if (!scopeId) return null
    const existingPromise = inFlightEnsureByScope.get(scopeId)
    if (existingPromise) return existingPromise

    const state = get()
    const client = state.client
    const existing = findBoundNonArchivedSession(state.sessions, state.activeSessionId, scopeId)
    if (existing) return existing.session_id

    let jobRef: Promise<SessionId | null> | null = null
    const job = (async (): Promise<SessionId | null> => {
      try {
        const cur = get()
        if (cur.client !== client) return null

        const matchNow = findBoundNonArchivedSession(cur.sessions, cur.activeSessionId, scopeId)
        if (matchNow) return matchNow.session_id

        const { workspace, defaultBotId } = resolveAuthoritativeWorkspaceForScope(cur, scopeId)
        if (!workspace || workspace.kind === 'unbound') {
          cur.pushToast({ tone: 'err', text: i18n.t('projects.ideWorkspaceUnavailable') })
          return null
        }

        const trusted = cur.boundWorkspacesLoaded
          ? isTrustedDaemonWorkspace(workspace, [], {}, cur.boundWorkspaces)
          : isTrustedDaemonWorkspace(workspace, cur.sessions, cur.snapshots, cur.boundWorkspaces)
        if (client.mode === 'tauri' && !trusted) {
          cur.pushToast({ tone: 'err', text: i18n.t('chat.workspaceTauriUnsupported') })
          return null
        }

        const target: SessionTarget = {
          kind: 'direct_bot',
          bot_id: defaultBotId ?? cur.bots[0]?.bot_id ?? 'bot-architect',
        }
        const res = await client.command({
          op: 'create_session',
          target,
          workspace,
          title: null,
        })
        if (get().client !== client) return null
        if (res.op !== 'session_created') {
          get().pushToast({ tone: 'err', text: i18n.t('projects.ideWorkspaceBindFailed') })
          return null
        }

        const created = res.session
        if (
          created.archived ||
          created.workspace.kind === 'unbound' ||
          created.workspace.scope_id !== scopeId
        ) {
          get().pushToast({ tone: 'err', text: i18n.t('projects.ideWorkspaceBindFailed') })
          return null
        }

        set((s) => ({
          sessions: [created, ...s.sessions.filter((x) => x.session_id !== created.session_id)].sort(
            (a, b) => b.updated_at_ms - a.updated_at_ms,
          ),
        }) as Partial<T>)
        return created.session_id
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: pe.message, code: pe.code })
          }
        }
        return null
      } finally {
        if (jobRef && inFlightEnsureByScope.get(scopeId) === jobRef) {
          inFlightEnsureByScope.delete(scopeId)
        }
      }
    })()

    jobRef = job
    inFlightEnsureByScope.set(scopeId, job)
    return job
  }

  return {
    ensureBoundSessionForScope,

    openProjectInBuiltinIde: async (scopeId) => {
      const client = get().client
      const sid = await ensureBoundSessionForScope(scopeId)
      if (!sid || get().client !== client) return false
      if (get().activeSessionId !== sid) {
        await get().selectSession(sid)
        if (get().client !== client || get().activeSessionId !== sid) return false
      }
      get().setActiveView('chat')
      get().setSidecarOpen(true)
      get().setSidecarTab('ide')
      get().openWorkbenchTab('ide')
      await get().loadWorkspaceFiles(sid, scopeId, null)
      return true
    },

    openProjectInExternalEditor: async (scopeId) => {
      const client = get().client
      const sid = await ensureBoundSessionForScope(scopeId)
      if (!sid || get().client !== client) return false
      return get().openWorkspaceInEditor(sid, scopeId, '.')
    },

    openProjectInTerminal: async (scopeId) => {
      const client = get().client
      const sid = await ensureBoundSessionForScope(scopeId)
      if (!sid || get().client !== client) return false
      return get().openWorkspaceInTerminal(sid, scopeId, '.')
    },

    resetTransient: () => {
      inFlightEnsureByScope.clear()
    },
  }
}
