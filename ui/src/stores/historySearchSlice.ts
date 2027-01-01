// Wave 3.2B-1 Cross-Session FTS5 History Search Store Slice (D40 anti-bloat).
// Features 180ms debounced search, monotonic request-seq race guard, pagination, and jump-and-highlight.
import {
  DEFAULT_HISTORY_SEARCH_LIMIT,
  type HistorySearchHit,
  type SessionId,
} from '@hexagon/protocol-ts'
import { normalizeProtocolError } from '@/transport'
import type { W3Slice, W3SliceHost } from './w3Types'

export type HistorySearchScope = 'all' | 'current_workspace'

export interface HistorySearchSlice {
  searchModalOpen: boolean
  searchQuery: string
  searchScope: HistorySearchScope
  searchIncludeArchived: boolean
  searchHits: HistorySearchHit[]
  searchTotalHits: number
  searchHasMore: boolean
  searchElapsedMs: number | null
  searchLoading: boolean
  searchError: string | null
  searchOffset: number
  highlightedMessageSeq: { sessionId: SessionId; seq: number } | null

  setSearchModalOpen: (open: boolean) => void
  setSearchQuery: (query: string) => void
  setSearchScope: (scope: HistorySearchScope) => void
  setSearchIncludeArchived: (include: boolean) => void
  executeHistorySearch: (opts?: { append?: boolean; queryOverride?: string }) => Promise<HistorySearchHit[]>
  loadMoreHistorySearch: () => Promise<HistorySearchHit[]>
  jumpToSearchHit: (hit: HistorySearchHit) => Promise<void>
  startHighlightPulse: (sessionId: SessionId, seq: number) => void
  clearHighlightedMessageSeq: () => void
  resetHistorySearchTransient: () => void
}

const DEBOUNCE_MS = 180
const HIGHLIGHT_CLEAR_MS = 2600

export function createHistorySearchSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): HistorySearchSlice {
  let activeSearchReqSeq = 0
  let debounceTimer: ReturnType<typeof setTimeout> | null = null
  let highlightTimer: ReturnType<typeof setTimeout> | null = null

  const clearDebounce = () => {
    if (debounceTimer) {
      clearTimeout(debounceTimer)
      debounceTimer = null
    }
  }

  const clearHighlightTimer = () => {
    if (highlightTimer) {
      clearTimeout(highlightTimer)
      highlightTimer = null
    }
  }

  const resolveCurrentWorkspaceScopeId = (): string | null => {
    const s = get()
    const sid = s.activeSessionId
    if (!sid) return null
    const ws =
      s.snapshots[sid]?.summary.workspace ??
      s.sessions.find((item) => item.session_id === sid)?.workspace
    return ws && ws.kind !== 'unbound' ? ws.scope_id : null
  }

  return {
    searchModalOpen: false,
    searchQuery: '',
    searchScope: 'all',
    searchIncludeArchived: false,
    searchHits: [],
    searchTotalHits: 0,
    searchHasMore: false,
    searchElapsedMs: null,
    searchLoading: false,
    searchError: null,
    searchOffset: 0,
    highlightedMessageSeq: null,

    setSearchModalOpen: (open) => {
      if (!open) {
        clearDebounce()
        activeSearchReqSeq += 1
        set({
          searchModalOpen: false,
          searchLoading: false,
          searchHits: [] as HistorySearchHit[],
          searchTotalHits: 0,
          searchHasMore: false,
          searchElapsedMs: null,
          searchOffset: 0,
        } as unknown as Partial<T>)
        return
      }
      const nextScope: HistorySearchScope =
        get().searchScope === 'current_workspace' && !resolveCurrentWorkspaceScopeId() ? 'all' : get().searchScope
      set({ searchModalOpen: true, searchScope: nextScope } as Partial<T>)
      if (get().searchQuery.trim().length > 0) {
        void get().executeHistorySearch({ append: false })
      }
    },

    setSearchQuery: (query) => {
      clearDebounce()
      set({ searchQuery: query, searchError: null } as Partial<T>)
      if (query.trim().length === 0) {
        activeSearchReqSeq += 1
        set({
          searchHits: [] as HistorySearchHit[],
          searchTotalHits: 0,
          searchHasMore: false,
          searchElapsedMs: null,
          searchLoading: false,
          searchOffset: 0,
        } as unknown as Partial<T>)
        return
      }
      debounceTimer = setTimeout(() => {
        debounceTimer = null
        void get().executeHistorySearch({ append: false })
      }, DEBOUNCE_MS)
    },

    setSearchScope: (scope) => {
      clearDebounce()
      const effectiveScope: HistorySearchScope =
        scope === 'current_workspace' && !resolveCurrentWorkspaceScopeId() ? 'all' : scope
      set({ searchScope: effectiveScope } as Partial<T>)
      if (get().searchQuery.trim().length > 0) {
        void get().executeHistorySearch({ append: false })
      }
    },

    setSearchIncludeArchived: (include) => {
      clearDebounce()
      set({ searchIncludeArchived: include } as Partial<T>)
      if (get().searchQuery.trim().length > 0) {
        void get().executeHistorySearch({ append: false })
      }
    },

    executeHistorySearch: async (opts) => {
      clearDebounce()
      const state = get()
      const query = (opts?.queryOverride ?? state.searchQuery).trim()
      if (!query) {
        activeSearchReqSeq += 1
        set({
          searchHits: [] as HistorySearchHit[],
          searchTotalHits: 0,
          searchHasMore: false,
          searchElapsedMs: null,
          searchLoading: false,
          searchError: null,
          searchOffset: 0,
        } as unknown as Partial<T>)
        return []
      }
      const append = Boolean(opts?.append)
      const offset = append ? state.searchOffset : 0
      const reqSeq = ++activeSearchReqSeq
      const client = state.client
      const currentScopeId = resolveCurrentWorkspaceScopeId()
      const effectiveScope: HistorySearchScope =
        state.searchScope === 'current_workspace' && !currentScopeId ? 'all' : state.searchScope
      const workspaceScopeId = effectiveScope === 'current_workspace' ? currentScopeId : null

      set({ searchScope: effectiveScope, searchLoading: true, searchError: null } as Partial<T>)

      try {
        const res = await client.query({
          op: 'search_history',
          query,
          session_id: null,
          workspace_scope_id: workspaceScopeId,
          include_archived: state.searchIncludeArchived,
          limit: DEFAULT_HISTORY_SEARCH_LIMIT,
          offset,
        })
        // Monotonic request-seq race guard: drop stale or superseded responses cleanly.
        if (
          reqSeq !== activeSearchReqSeq ||
          get().client !== client ||
          (!opts?.queryOverride && get().searchQuery.trim().length === 0)
        ) {
          return []
        }
        if (res.op === 'history_search_results') {
          set((s) => {
            const nextHits = append ? [...s.searchHits, ...res.hits] : res.hits
            return {
              searchHits: nextHits,
              searchTotalHits: res.total_hits,
              searchHasMore: res.has_more,
              searchElapsedMs: res.elapsed_ms,
              searchLoading: false,
              searchError: null,
              searchOffset: offset + res.hits.length,
            } as Partial<T>
          })
          return res.hits
        }
        return []
      } catch (err) {
        if (reqSeq !== activeSearchReqSeq || get().client !== client) return []
        const pe = normalizeProtocolError(err)
        set({ searchLoading: false, searchError: pe.message } as Partial<T>)
        return []
      }
    },

    loadMoreHistorySearch: async () => {
      const s = get()
      if (s.searchLoading || !s.searchHasMore) return []
      return s.executeHistorySearch({ append: true })
    },

    jumpToSearchHit: async (hit) => {
      clearDebounce()
      clearHighlightTimer()
      const client = get().client
      const target = hit.seq > 0 ? { sessionId: hit.session_id, seq: hit.seq } : null
      set({
        searchModalOpen: false,
        ...(target ? { highlightedMessageSeq: target } : {}),
      } as Partial<T>)
      get().setActiveView('chat')
      const state = get()
      if (state.activeSessionId !== hit.session_id || !state.snapshots[hit.session_id]) {
        try {
          await state.selectSession(hit.session_id)
        } catch (err) {
          if (target) {
            set((cur) =>
              cur.highlightedMessageSeq &&
              cur.highlightedMessageSeq.sessionId === target.sessionId &&
              cur.highlightedMessageSeq.seq === target.seq
                ? ({ highlightedMessageSeq: null } as Partial<T>)
                : ({} as Partial<T>),
            )
          }
          throw err
        }
      }
      if (get().client !== client || get().activeSessionId !== hit.session_id) {
        if (target) {
          set((cur) =>
            cur.highlightedMessageSeq &&
            cur.highlightedMessageSeq.sessionId === target.sessionId &&
            cur.highlightedMessageSeq.seq === target.seq
              ? ({ highlightedMessageSeq: null } as Partial<T>)
              : ({} as Partial<T>),
          )
        }
        return
      }
      if (target) {
        set({ highlightedMessageSeq: target } as Partial<T>)
        // Fallback safety timer in case the list is unmounted; restarted via startHighlightPulse once settled.
        highlightTimer = setTimeout(() => {
          highlightTimer = null
          set((cur) =>
            cur.highlightedMessageSeq &&
            cur.highlightedMessageSeq.sessionId === target.sessionId &&
            cur.highlightedMessageSeq.seq === target.seq
              ? ({ highlightedMessageSeq: null } as Partial<T>)
              : ({} as Partial<T>),
          )
        }, HIGHLIGHT_CLEAR_MS + 1400)
      }
    },

    startHighlightPulse: (sessionId, seq) => {
      const cur = get().highlightedMessageSeq
      if (!cur || cur.sessionId !== sessionId || cur.seq !== seq) return
      clearHighlightTimer()
      highlightTimer = setTimeout(() => {
        highlightTimer = null
        set((state) =>
          state.highlightedMessageSeq &&
          state.highlightedMessageSeq.sessionId === sessionId &&
          state.highlightedMessageSeq.seq === seq
            ? ({ highlightedMessageSeq: null } as Partial<T>)
            : ({} as Partial<T>),
        )
      }, HIGHLIGHT_CLEAR_MS)
    },

    clearHighlightedMessageSeq: () => {
      clearHighlightTimer()
      set({ highlightedMessageSeq: null } as Partial<T>)
    },

    resetHistorySearchTransient: () => {
      clearDebounce()
      clearHighlightTimer()
      activeSearchReqSeq += 1
      set({
        searchModalOpen: false,
        searchQuery: '',
        searchScope: 'all',
        searchIncludeArchived: false,
        searchHits: [] as HistorySearchHit[],
        searchTotalHits: 0,
        searchHasMore: false,
        searchElapsedMs: null,
        searchLoading: false,
        searchError: null,
        searchOffset: 0,
        highlightedMessageSeq: null,
      } as unknown as Partial<T>)
    },
  }
}
