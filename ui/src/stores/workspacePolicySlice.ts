// Wave 3.2B-1 On-Demand Workspace Context Policy & .hexignore Privacy Shield Slice (<= 110 lines, D40).
// Strictly on-demand read-only query (`GetWorkspaceContextPolicy`); NEVER background polls.
import type { SessionId, WorkspaceContextPolicySnapshot } from '@hexagon/protocol-ts'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError } from '@/transport'
import type { W3Slice, W3SliceHost } from './w3Types'

export interface WorkspacePolicySlice {
  workspacePolicyBySession: Record<SessionId, WorkspaceContextPolicySnapshot | null>
  workspacePolicyLoadingBySession: Record<SessionId, boolean>
  workspacePolicyErrorBySession: Record<SessionId, string | null>

  fetchWorkspaceContextPolicy: (sessionId: SessionId) => Promise<WorkspaceContextPolicySnapshot | null>
  invalidateWorkspacePolicy: (sessionId: SessionId) => void
  resetWorkspacePolicyTransient: () => void
}

export function createWorkspacePolicySlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): WorkspacePolicySlice {
  const reqSeqBySession = new Map<SessionId, number>()
  let globalEpoch = 0

  return {
    workspacePolicyBySession: {},
    workspacePolicyLoadingBySession: {},
    workspacePolicyErrorBySession: {},

    fetchWorkspaceContextPolicy: async (sessionId) => {
      const client = get().client
      const epoch = globalEpoch
      const seq = (reqSeqBySession.get(sessionId) ?? 0) + 1
      reqSeqBySession.set(sessionId, seq)

      set((s) => ({
        workspacePolicyLoadingBySession: { ...s.workspacePolicyLoadingBySession, [sessionId]: true },
        workspacePolicyErrorBySession: { ...s.workspacePolicyErrorBySession, [sessionId]: null },
      }) as Partial<T>)

      try {
        const res = await client.query({
          op: 'get_workspace_context_policy',
          session_id: sessionId,
        })
        if (epoch !== globalEpoch || reqSeqBySession.get(sessionId) !== seq || get().client !== client) {
          return null
        }
        if (res.op === 'workspace_context_policy') {
          set((s) => ({
            workspacePolicyBySession: { ...s.workspacePolicyBySession, [sessionId]: res.policy },
            workspacePolicyLoadingBySession: { ...s.workspacePolicyLoadingBySession, [sessionId]: false },
            workspacePolicyErrorBySession: { ...s.workspacePolicyErrorBySession, [sessionId]: null },
          }) as Partial<T>)
          return res.policy
        }
        return null
      } catch (err) {
        if (epoch !== globalEpoch || reqSeqBySession.get(sessionId) !== seq || get().client !== client) {
          return null
        }
        const pe = normalizeProtocolError(err)
        set((s) => ({
          workspacePolicyLoadingBySession: { ...s.workspacePolicyLoadingBySession, [sessionId]: false },
          workspacePolicyErrorBySession: {
            ...s.workspacePolicyErrorBySession,
            [sessionId]: formatProtocolErrorMessage(pe),
          },
        }) as Partial<T>)
        return null
      }
    },

    invalidateWorkspacePolicy: (sessionId) => {
      reqSeqBySession.delete(sessionId)
      set((s) => {
        const nextPolicy = { ...s.workspacePolicyBySession }
        delete nextPolicy[sessionId]
        const nextErr = { ...s.workspacePolicyErrorBySession }
        delete nextErr[sessionId]
        return {
          workspacePolicyBySession: nextPolicy,
          workspacePolicyErrorBySession: nextErr,
        } as Partial<T>
      })
    },

    resetWorkspacePolicyTransient: () => {
      globalEpoch += 1
      reqSeqBySession.clear()
      set({
        workspacePolicyBySession: {},
        workspacePolicyLoadingBySession: {},
        workspacePolicyErrorBySession: {},
      } as Partial<T>)
    },
  }
}
