// Real Single-Client Split-Pane Chat Slice (P0-1 / D40).
// Supports 1x1, 1x2, 1x3, and 2x2 layouts backed strictly by real sessions in store.sessions
// and loads secondary pane snapshots via the single existing daemon client (zero extra UDS connections).
import type { SessionId } from '@hexagon/protocol-ts'
import { readW3Storage, writeW3Storage } from '@/stores/storage'
import type { W3Slice, W3SliceHost } from '@/stores/w3Types'

export type SplitLayoutMode = '1x1' | '1x2' | '1x3' | '2x2'

export interface SplitPaneSlice {
  splitLayout: SplitLayoutMode
  splitPaneSessionIds: (SessionId | null)[]
  focusedPaneIndex: number

  setSplitLayout: (layout: SplitLayoutMode) => void
  setSplitPaneSession: (paneIndex: number, sessionId: SessionId) => Promise<void>
  closeSplitPane: (paneIndex: number) => void
  setFocusedPaneIndex: (index: number) => void
}

export function paneCountForLayout(layout: SplitLayoutMode): number {
  if (layout === '1x2') return 2
  if (layout === '1x3') return 3
  if (layout === '2x2') return 4
  return 1
}

function layoutForPaneCount(count: number): SplitLayoutMode {
  if (count >= 4) return '2x2'
  if (count === 3) return '1x3'
  if (count === 2) return '1x2'
  return '1x1'
}

export function createSplitPaneSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): SplitPaneSlice {
  const initialLayoutRaw = readW3Storage<string>('splitLayout', '1x1')
  const initialLayout: SplitLayoutMode =
    initialLayoutRaw === '1x2' || initialLayoutRaw === '1x3' || initialLayoutRaw === '2x2'
      ? initialLayoutRaw
      : '1x1'

  return {
    splitLayout: initialLayout,
    splitPaneSessionIds: readW3Storage<(SessionId | null)[]>('splitPaneSessionIds', []),
    focusedPaneIndex: 0,

    setSplitLayout: (layout) => {
      const state = get()
      const totalPanes = paneCountForLayout(layout)
      const secondaryNeeded = Math.max(0, totalPanes - 1)
      const existing = state.splitPaneSessionIds.slice(0, secondaryNeeded)
      const used = new Set<SessionId>()
      if (state.activeSessionId) used.add(state.activeSessionId)
      for (const sid of existing) {
        if (sid) used.add(sid)
      }
      const available = state.sessions
        .filter((s) => !s.archived)
        .map((s) => s.session_id)

      const nextSecondary: (SessionId | null)[] = [...existing]
      while (nextSecondary.length < secondaryNeeded) {
        const unused = available.find((sid) => !used.has(sid))
        const picked = unused ?? available[0] ?? state.activeSessionId ?? null
        if (picked) used.add(picked)
        nextSecondary.push(picked)
      }

      writeW3Storage('splitLayout', layout)
      writeW3Storage('splitPaneSessionIds', nextSecondary)
      set((s) => ({
        splitLayout: layout,
        splitPaneSessionIds: nextSecondary,
        focusedPaneIndex: Math.min(s.focusedPaneIndex, totalPanes - 1),
      }) as Partial<T>)

      // Load snapshots on demand for newly assigned secondary panes using the single daemon client.
      for (const sid of nextSecondary) {
        if (sid && !state.snapshots[sid]) {
          void state.refreshSessionSnapshot(sid)
        }
      }
    },

    setSplitPaneSession: async (paneIndex, sessionId) => {
      if (paneIndex <= 0) {
        await get().selectSession(sessionId)
        return
      }
      const secondaryIdx = paneIndex - 1
      set((s) => {
        const next = [...s.splitPaneSessionIds]
        while (next.length <= secondaryIdx) next.push(null)
        next[secondaryIdx] = sessionId
        writeW3Storage('splitPaneSessionIds', next)
        return { splitPaneSessionIds: next } as Partial<T>
      })
      if (!get().snapshots[sessionId]) {
        await get().refreshSessionSnapshot(sessionId)
      }
    },

    closeSplitPane: (paneIndex) => {
      const state = get()
      const currentCount = paneCountForLayout(state.splitLayout)
      if (currentCount <= 1) return
      const nextCount = currentCount - 1
      const nextLayout = layoutForPaneCount(nextCount)
      if (paneIndex === 0) {
        // Promote first secondary pane to primary if available
        const promoted = state.splitPaneSessionIds[0]
        const remaining = state.splitPaneSessionIds.slice(1, Math.max(0, nextCount - 1))
        writeW3Storage('splitLayout', nextLayout)
        writeW3Storage('splitPaneSessionIds', remaining)
        set({
          splitLayout: nextLayout,
          splitPaneSessionIds: remaining,
          focusedPaneIndex: 0,
        } as Partial<T>)
        if (promoted) void state.selectSession(promoted)
        return
      }
      const secondaryIdx = paneIndex - 1
      const nextSecondary = state.splitPaneSessionIds.filter((_, i) => i !== secondaryIdx)
      writeW3Storage('splitLayout', nextLayout)
      writeW3Storage('splitPaneSessionIds', nextSecondary)
      set((s) => ({
        splitLayout: nextLayout,
        splitPaneSessionIds: nextSecondary,
        focusedPaneIndex: Math.min(s.focusedPaneIndex, nextCount - 1),
      }) as Partial<T>)
    },

    setFocusedPaneIndex: (index) => {
      const maxIdx = paneCountForLayout(get().splitLayout) - 1
      set({ focusedPaneIndex: Math.max(0, Math.min(index, maxIdx)) } as Partial<T>)
    },
  }
}
