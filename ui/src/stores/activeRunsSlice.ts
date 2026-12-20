// Wave 3.4B Unified Active Runs Projection Slice (D42-2 / D40 anti-bloat).
// Single authoritative projection feeding ONLY the 3 existing UI surfaces:
// 1) SidebarSessionsList, 2) GroupTasksDrawer, 3) SidebarFooterDock + Keep Awake popovers.
// Zero 4th monitor panel, zero polling timers, zero idle wakeups when 0 runs are active.
import type { ActiveRunEntry, SafeU64, SessionId } from '@hexagon/protocol-ts'
import type { StreamSubscriptionHandle } from '@/transport'
import type { W3Slice, W3SliceHost } from './w3Types'

export interface ActiveRunsSlice {
  activeRuns: ActiveRunEntry[]
  activeRunsSnapshotAtMs: SafeU64 | null

  refreshActiveRuns: () => Promise<ActiveRunEntry[]>
  applyActiveRunsChanged: (runs: ActiveRunEntry[], snapshotAtMs: SafeU64) => void
  subscribeActiveRuns: () => Promise<void>
  unsubscribeActiveRuns: () => Promise<void>
  jumpToActiveRun: (run: ActiveRunEntry) => Promise<void>
  stopActiveRun: (sessionId: SessionId) => Promise<boolean>
  resetActiveRunsTransient: () => Promise<void>
}

export function createActiveRunsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): ActiveRunsSlice {
  let runsEpoch = 0
  let listSeq = 0
  let activeSub: StreamSubscriptionHandle | null = null
  let activeSubClient: unknown = null

  const detachSub = async () => {
    const sub = activeSub
    activeSub = null
    activeSubClient = null
    if (sub) {
      await sub.unsubscribe().catch(() => {})
    }
  }

  return {
    activeRuns: [],
    activeRunsSnapshotAtMs: null,

    refreshActiveRuns: async () => {
      const client = get().client
      const epoch = runsEpoch
      const seq = ++listSeq
      try {
        const res = await client.query({ op: 'list_active_runs' })
        if (get().client !== client || epoch !== runsEpoch || seq !== listSeq) return []
        if (res.op === 'active_run_list') {
          const cur = get().activeRunsSnapshotAtMs
          if (cur !== null && res.snapshot_at_ms < cur) {
            return get().activeRuns
          }
          set({
            activeRuns: res.runs,
            activeRunsSnapshotAtMs: res.snapshot_at_ms,
          } as Partial<T>)
          return res.runs
        }
        return get().activeRuns
      } catch {
        return get().activeRuns
      }
    },

    applyActiveRunsChanged: (runs, snapshotAtMs) => {
      const cur = get().activeRunsSnapshotAtMs
      if (cur !== null && snapshotAtMs < cur) return
      set({
        activeRuns: runs,
        activeRunsSnapshotAtMs: snapshotAtMs,
      } as Partial<T>)
    },

    subscribeActiveRuns: async () => {
      const client = get().client
      const epoch = runsEpoch
      if (activeSub && activeSubClient === client) return
      await detachSub()
      if (get().client !== client || epoch !== runsEpoch) return
      try {
        const sub = await client.subscribe(
          { kind: 'active_runs' },
          {
            onEvent: (payload) => {
              if (get().client !== client || epoch !== runsEpoch) return
              if (payload.channel === 'active_runs_changed') {
                get().applyActiveRunsChanged(payload.runs, payload.snapshot_at_ms)
              }
            },
          },
          { sinceSeq: null },
        )
        if (get().client !== client || epoch !== runsEpoch) {
          await sub.unsubscribe().catch(() => {})
          return
        }
        activeSub = sub
        activeSubClient = client
      } catch {
        // Ignore if transport does not expose active_runs stream in legacy mocks
      }
    },

    unsubscribeActiveRuns: async () => {
      await detachSub()
    },

    jumpToActiveRun: async (run) => {
      get().setActiveView('chat')
      await get().selectSession(run.session_id)
    },

    stopActiveRun: async (sessionId) => {
      return await get().cancelActiveTurn(sessionId)
    },

    resetActiveRunsTransient: async () => {
      runsEpoch += 1
      listSeq += 1
      set({
        activeRuns: [],
        activeRunsSnapshotAtMs: null,
      } as unknown as Partial<T>)
      await detachSub()
    },
  }
}
