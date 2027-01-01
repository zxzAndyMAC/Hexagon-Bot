// Thin Wave 3 / 3.2A / D41 / D42 store slice composer combining high-cohesion domain slices (D40).
import { createAppSettingsSlice } from './stores/appSettingsSlice'
import { createComposerQueueSlice } from './stores/composerQueueSlice'
import { createMediaAssetsSlice } from './stores/mediaAssetsSlice'
import { createProjectsNeedsYouSlice } from './stores/projectsNeedsYouSlice'
import { createServicesSlice } from './stores/servicesSlice'
import { createSessionControlSlice } from './stores/sessionControlSlice'
import { createUiPrefsSlice } from './stores/uiPrefsSlice'
import { createWorkbenchSlice } from './stores/workbenchSlice'
import { createSplitPaneSlice } from './stores/splitPaneSlice'
import { createGroupTasksSlice } from './stores/groupTasksSlice'
import { createHistorySearchSlice } from './stores/historySearchSlice'
import { createSessionDeepOpsSlice } from './stores/sessionDeepOpsSlice'
import { createWorkspacePolicySlice } from './stores/workspacePolicySlice'
import { createUpgradeOpsSlice } from './stores/upgradeOpsSlice'
import { createSettingsOpsSlice } from './stores/settingsOpsSlice'
import { createSlashCommandsSlice } from './stores/slashCommandsSlice'
import { createVoiceSlice } from './stores/voiceSlice'
import { createActiveRunsSlice } from './stores/activeRunsSlice'
import { createArtifactsSlice } from './stores/artifactsSlice'
import { createHiringSlice } from './stores/hiringSlice'
import type { W3Slice, W3SliceHost } from './stores/w3Types'

export type { SplitLayoutMode, SplitPaneSlice } from './stores/splitPaneSlice'
export type { GroupTaskCommentsState, GroupTaskListMeta, GroupTasksSlice } from './stores/groupTasksSlice'
export type { HistorySearchScope, HistorySearchSlice } from './stores/historySearchSlice'
export type { ExportedMarkdownResult, SessionDeepOpsSlice } from './stores/sessionDeepOpsSlice'
export type { WorkspacePolicySlice } from './stores/workspacePolicySlice'
export type {
  AppUpdateChannel,
  AppUpdateUiError,
  AppUpdateUiStage,
  DaemonRestartStage,
  UpdateResumeBannerState,
  UpgradeOpsSlice,
} from './stores/upgradeOpsSlice'
export type { EcosystemImportSummary, SettingsOpsSlice } from './stores/settingsOpsSlice'
export type { SlashCommandsSlice } from './stores/slashCommandsSlice'
export type { VoiceCapturePhase, VoiceInsertionOutcome, VoiceReversiblePolish, VoiceSlice } from './stores/voiceSlice'
export type { ActiveRunsSlice } from './stores/activeRunsSlice'
export type { ArtifactItem, ArtifactKind, ArtifactsSlice, ArtifactViewMode, OpenArtifactInput } from './stores/artifactsSlice'
export type { HiringEntryContext, HiringSlice, HiringTtsPhase, HiringTtsUiState } from './stores/hiringSlice'
export type {
  AppSettingsSlice,
  ComposerQueueSlice,
  EnginesFilterKey,
  EnginesSubTab,
  EnginesViewMode,
  GroupReplyTarget,
  MediaAssetsSlice,
  NotificationPrefs,
  PermissionMode,
  QueuedComposerMessage,
  RejectedAttachmentNotice,
  SessionControlSlice,
  SessionSortMode,
  SettingsTab,
  W3Slice,
  W3SliceHost,
  WorkbenchTab,
  WorkbenchTabKind,
} from './stores/w3Types'

export function createW3Slice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): W3Slice {
  const workbench = createWorkbenchSlice(set, get)
  const artifacts = createArtifactsSlice(set, get)
  return {
    ...createServicesSlice(set, get),
    ...createProjectsNeedsYouSlice(set, get),
    ...workbench,
    ...createUiPrefsSlice(set, get),
    ...createAppSettingsSlice(set, get),
    ...createMediaAssetsSlice(set, get),
    ...createComposerQueueSlice(set, get),
    ...createSessionControlSlice(set, get),
    ...createSplitPaneSlice(set, get),
    ...createGroupTasksSlice(set, get),
    ...createHistorySearchSlice(set, get),
    ...createSessionDeepOpsSlice(set, get),
    ...createWorkspacePolicySlice(set, get),
    ...createUpgradeOpsSlice(set, get),
    ...createSettingsOpsSlice(set, get),
    ...createSlashCommandsSlice(set, get),
    ...createVoiceSlice(set, get),
    ...createActiveRunsSlice(set, get),
    ...artifacts,
    ...createHiringSlice(set, get),

    closeWorkbenchTab: (id) => {
      const closingTab = get().workbenchTabs.find((tb) => tb.id === id)
      workbench.closeWorkbenchTab(id)
      if (
        closingTab?.kind === 'artifact' &&
        !get().workbenchTabs.some((tb) => tb.kind === 'artifact') &&
        get().artifacts.length > 0
      ) {
        artifacts.clearCachedArtifacts()
      }
    },

    refreshW3Core: async () => {
      const client = get().client
      const [
        projRes,
        presetRes,
        svcRes,
        connRes,
        nyRes,
        quotaRes,
        awakeRes,
        updRes,
        suggRes,
        cliRes,
        appSettingsRes,
        hiringRes,
        speechCfgRes,
        wsSetsRes,
      ] = await Promise.all([
        client.query({ op: 'list_projects', include_archived: false }).catch(() => null),
        client.query({ op: 'list_provider_presets' }).catch(() => null),
        client.query({ op: 'list_services' }).catch(() => null),
        client.query({ op: 'list_connectors' }).catch(() => null),
        client.query({ op: 'list_needs_you', workspace_scope_id: null, include_resolved: false }).catch(() => null),
        client.query({ op: 'get_quota_windows', backend_id: null }).catch(() => null),
        client.query({ op: 'get_keep_awake' }).catch(() => null),
        client.query({ op: 'check_backend_update', backend_id: null }).catch(() => null),
        client.query({ op: 'list_look_around_suggestions', bot_id: null, include_resolved: false }).catch(() => null),
        client.cliStatus ? client.cliStatus().catch(() => null) : Promise.resolve(null),
        client.query({ op: 'get_app_settings' }).catch(() => null),
        client.query({ op: 'get_active_hiring_session' }).catch(() => null),
        client.query({ op: 'get_speech_config' }).catch(() => null),
        client.query({ op: 'list_workspace_sets' }).catch(() => null),
      ])
      if (get().client !== client) return
      set({
        projects: projRes && projRes.op === 'project_list' ? projRes.projects : get().projects,
        providerPresets: presetRes && presetRes.op === 'provider_preset_list' ? presetRes.presets : get().providerPresets,
        services: svcRes && svcRes.op === 'service_list' ? svcRes.services : get().services,
        connectors: connRes && connRes.op === 'connector_list' ? connRes.connectors : get().connectors,
        needsYouEntries: nyRes && nyRes.op === 'needs_you_list' ? nyRes.entries : get().needsYouEntries,
        quotaWindows: quotaRes && quotaRes.op === 'quota_windows' ? quotaRes.windows : get().quotaWindows,
        quotaObservedAtMs: quotaRes && quotaRes.op === 'quota_windows' ? quotaRes.observed_at_ms : get().quotaObservedAtMs,
        keepAwakeState: awakeRes && awakeRes.op === 'keep_awake' ? awakeRes.state : get().keepAwakeState,
        backendUpdates: updRes && updRes.op === 'backend_update_list' ? updRes.updates : get().backendUpdates,
        lookAroundSuggestions:
          suggRes && suggRes.op === 'look_around_suggestion_list' ? suggRes.suggestions : get().lookAroundSuggestions,
        cliStatus: cliRes ? cliRes.status : get().cliStatus,
        cliStatusDetail: cliRes ? cliRes : get().cliStatusDetail,
        appSettings:
          appSettingsRes && appSettingsRes.op === 'app_settings' ? appSettingsRes.settings : get().appSettings,
        appSettingsLoaded:
          appSettingsRes && appSettingsRes.op === 'app_settings' ? true : get().appSettingsLoaded,
        autonomyLevel:
          appSettingsRes && appSettingsRes.op === 'app_settings' && appSettingsRes.settings.default_autonomy_tier
            ? appSettingsRes.settings.default_autonomy_tier
            : get().autonomyLevel,
        hiringSession:
          hiringRes && hiringRes.op === 'active_hiring_session' ? (hiringRes.session ?? null) : get().hiringSession,
        speechConfig:
          speechCfgRes && speechCfgRes.op === 'speech_config' ? speechCfgRes.config : get().speechConfig,
        ...(wsSetsRes && wsSetsRes.op === 'workspace_set_list'
          ? { workspaceSets: wsSetsRes.sets, workspaceSetsLoaded: true }
          : {}),
      } as Partial<T>)
    },
  }
}
