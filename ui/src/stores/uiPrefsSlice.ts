// Client-side UI preferences, avatars & D2 autonomy Slice (<= 130 lines).
import type { AutonomyTier } from '@hexagon/protocol-ts'
import type { CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'
import { sanitizeCustomAvatarMap, sanitizeCustomAvatarMeta } from '@/lib/customAvatars'
import { readW3Storage, writeW3Storage } from './storage'
import type {
  EnginesSubTab,
  EnginesViewMode,
  ProjectsActiveTab,
  ProjectsSortMode,
  ProjectsViewMode,
  SessionSortMode,
  UiPrefsSlice,
  W3Slice,
  W3SliceHost,
} from './w3Types'

export type { ProjectsActiveTab, ProjectsSortMode, ProjectsViewMode }

export function createUiPrefsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): UiPrefsSlice {
  const storedEnginesTab = readW3Storage<string>('enginesActiveTab', 'usage')
  const initialEnginesTab: EnginesSubTab = storedEnginesTab === 'engines' ? 'engines' : 'usage'
  const storedProjectsView = readW3Storage<string>('projectsViewMode', 'list')
  const initialProjectsView: ProjectsViewMode = storedProjectsView === 'grid' ? 'grid' : 'list'
  const storedProjectsSort = readW3Storage<string>('projectsSortMode', 'recent')
  const initialProjectsSort: ProjectsSortMode =
    storedProjectsSort === 'name' || storedProjectsSort === 'sessions' ? storedProjectsSort : 'recent'

  return {
    sessionSortMode: readW3Storage<SessionSortMode>('sessionSortMode', 'recent'),
    pinnedSessionIds: readW3Storage<string[]>('pinnedSessionIds', []),
    enginesActiveTab: initialEnginesTab,
    enginesFilter: 'all',
    enginesViewMode: readW3Storage<EnginesViewMode>('enginesViewMode', 'grid'),
    settingsActiveTab: 'providers',
    customAvatars: sanitizeCustomAvatarMap(readW3Storage<Record<string, CustomAvatarMeta>>('customAvatars', {})),
    autonomyLevel: readW3Storage<AutonomyTier>('autonomyLevel', 'l1'),
    permissionModeBySession: {},
    reasoningEffortBySession: {},
    groupReplyTargetBySession: {},
    recentMentionIds: readW3Storage<string[]>('recentMentionIds', []),
    nativePromptPendingCount: 0,
    sidebarProjectFilterScopeId: null,
    editingProjectId: null,
    projectsActiveTab: 'saved',
    projectsTabUserSelected: false,
    projectsViewMode: initialProjectsView,
    projectsSortMode: initialProjectsSort,

    setSessionSortMode: (mode) => {
      writeW3Storage('sessionSortMode', mode)
      set({ sessionSortMode: mode } as Partial<T>)
    },

    togglePinSession: (sessionId) => {
      set((s) => {
        const exists = s.pinnedSessionIds.includes(sessionId)
        const next = exists ? s.pinnedSessionIds.filter((id) => id !== sessionId) : [sessionId, ...s.pinnedSessionIds]
        writeW3Storage('pinnedSessionIds', next)
        return { pinnedSessionIds: next } as Partial<T>
      })
    },

    setEnginesActiveTab: (tab) => {
      writeW3Storage('enginesActiveTab', tab)
      set({ enginesActiveTab: tab } as Partial<T>)
    },

    setEnginesFilter: (filter) => set({ enginesFilter: filter } as Partial<T>),

    setEnginesViewMode: (mode) => {
      writeW3Storage('enginesViewMode', mode)
      set({ enginesViewMode: mode } as Partial<T>)
    },

    setSettingsActiveTab: (tab) => set({ settingsActiveTab: tab } as Partial<T>),

    openSettingsOnTab: (tab) => {
      set({ settingsActiveTab: tab } as Partial<T>)
      get().setSettingsOpen(true)
    },

    setCustomAvatar: (entityId, meta) => {
      set((s) => {
        const next = { ...s.customAvatars }
        const sanitized = sanitizeCustomAvatarMeta(meta)
        if (sanitized) next[entityId] = sanitized
        else delete next[entityId]
        writeW3Storage('customAvatars', next)
        return { customAvatars: next } as Partial<T>
      })
    },

    setAutonomyLevel: (level) => {
      writeW3Storage('autonomyLevel', level)
      set({ autonomyLevel: level } as Partial<T>)
    },

    setPermissionMode: (sessionId, mode) => {
      set((s) => ({ permissionModeBySession: { ...s.permissionModeBySession, [sessionId]: mode } }) as Partial<T>)
    },

    setReasoningEffort: (sessionId, effort) => {
      set((s) => ({ reasoningEffortBySession: { ...s.reasoningEffortBySession, [sessionId]: effort } }) as Partial<T>)
    },

    setGroupReplyTarget: (sessionId, target) => {
      set((s) => ({ groupReplyTargetBySession: { ...s.groupReplyTargetBySession, [sessionId]: target } }) as Partial<T>)
    },

    recordMentionUse: (id) => {
      set((s) => {
        const next = [id, ...s.recentMentionIds.filter((x) => x !== id)].slice(0, 12)
        writeW3Storage('recentMentionIds', next)
        return { recentMentionIds: next } as Partial<T>
      })
    },

    beginNativePrompt: () => {
      set((s) => ({ nativePromptPendingCount: s.nativePromptPendingCount + 1 }) as Partial<T>)
    },

    endNativePrompt: () => {
      set((s) => ({ nativePromptPendingCount: Math.max(0, s.nativePromptPendingCount - 1) }) as Partial<T>)
    },

    setSidebarProjectFilterScopeId: (scopeId) => {
      set({ sidebarProjectFilterScopeId: scopeId } as Partial<T>)
    },

    setEditingProjectId: (projectId) => {
      set({ editingProjectId: projectId } as Partial<T>)
    },

    setProjectsActiveTab: (tab) => {
      set({ projectsActiveTab: tab, projectsTabUserSelected: true } as Partial<T>)
    },

    setProjectsViewMode: (mode) => {
      writeW3Storage('projectsViewMode', mode)
      set({ projectsViewMode: mode } as Partial<T>)
    },

    setProjectsSortMode: (mode) => {
      writeW3Storage('projectsSortMode', mode)
      set({ projectsSortMode: mode } as Partial<T>)
    },
  }
}
