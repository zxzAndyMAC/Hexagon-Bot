// Client-side UI preferences, avatars, voice config, D2 autonomy & local group tasks Slice (<= 150 lines).
import type { AutonomyTier } from '@hexagon/protocol-ts'
import type { CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'
import { sanitizeCustomAvatarMap, sanitizeCustomAvatarMeta } from '@/lib/customAvatars'
import { readW3Storage, writeW3Storage } from './storage'
import type {
  EnginesSubTab,
  EnginesViewMode,
  LocalGroupTask,
  SessionSortMode,
  UiPrefsSlice,
  VoiceConfig,
  W3Slice,
  W3SliceHost,
} from './w3Types'

export function createUiPrefsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): UiPrefsSlice {
  const storedEnginesTab = readW3Storage<string>('enginesActiveTab', 'usage')
  const initialEnginesTab: EnginesSubTab = storedEnginesTab === 'engines' ? 'engines' : 'usage'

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
    voiceConfig: readW3Storage<VoiceConfig>('voiceConfig', {
      activeModelId: null,
      languageHint: 'auto',
      hotwords: '',
      aiPolishEnabled: false,
    }),
    localGroupTasks: readW3Storage<LocalGroupTask[]>('localGroupTasks', []),
    recentMentionIds: readW3Storage<string[]>('recentMentionIds', []),
    nativePromptPendingCount: 0,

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

    updateVoiceConfig: (patch) => {
      set((s) => {
        const next = { ...s.voiceConfig, ...patch }
        writeW3Storage('voiceConfig', next)
        return { voiceConfig: next } as Partial<T>
      })
    },

    addLocalGroupTask: (sessionId, title, summary, assigneeBotId) => {
      const task: LocalGroupTask = {
        id: `local-task-${Date.now()}`,
        sessionId,
        title: title.trim(),
        status: 'planned',
        assigneeBotId,
        summary: summary.trim(),
        createdAtMs: Date.now(),
        comments: [],
      }
      set((s) => {
        const next = [task, ...s.localGroupTasks]
        writeW3Storage('localGroupTasks', next)
        return { localGroupTasks: next } as Partial<T>
      })
    },

    updateLocalGroupTaskStatus: (taskId, status) => {
      set((s) => {
        const next = s.localGroupTasks.map((tk) => (tk.id === taskId ? { ...tk, status } : tk))
        writeW3Storage('localGroupTasks', next)
        return { localGroupTasks: next } as Partial<T>
      })
    },

    addLocalGroupTaskComment: (taskId, author, text) => {
      if (!text.trim()) return
      set((s) => {
        const next = s.localGroupTasks.map((tk) =>
          tk.id === taskId
            ? { ...tk, comments: [...tk.comments, { id: `cmt-${Date.now()}`, author, text: text.trim(), createdAtMs: Date.now() }] }
            : tk,
        )
        writeW3Storage('localGroupTasks', next)
        return { localGroupTasks: next } as Partial<T>
      })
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
  }
}
