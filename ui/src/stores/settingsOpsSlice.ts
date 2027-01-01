// Wave 3.4A Storage Governance, Redacted Audit Log, Keyless Config Backup,
// External Ecosystem Import, Lazy Open Source Notices & Directory Editor/Terminal Slice.
import type {
  AuditLogEntry,
  AuditLogFilter,
  ConfigBackupExport,
  ConfigImportMode,
  ConfigImportPreview,
  EcosystemImportItem,
  SafeU64,
  SessionId,
  SessionSummary,
  StorageCleanupTarget,
  StorageSummary,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatBytes } from '@/lib/formatBytes'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { createProjectIdeActionController } from '@/lib/projectIdeActions'
import {
  normalizeProtocolError,
  requireNativeCommand,
  shouldRouteConfigBackupImportNative,
  shouldRouteEcosystemImportNative,
  type ThirdPartyNotices,
} from '@/transport'
import type { W3Slice, W3SliceHost } from './w3Types'

const ALLOWED_CLEANUP_TARGETS = new Set<StorageCleanupTarget>([
  'spool_cache',
  'old_snapshots',
  'debug_logs',
  'orphan_assets',
  'stale_checkpoints',
  'incremental_vacuum',
])

export interface EcosystemImportSummary {
  importedCount: number
  skippedCount: number
  pendingKeychainBindings: string[]
}

export interface SettingsOpsSlice {
  storageSummary: StorageSummary | null
  storageLoading: boolean
  storageCleaning: boolean
  auditEntries: AuditLogEntry[]
  auditNextBeforeMs: SafeU64 | null
  auditHasMore: boolean
  auditLoading: boolean
  auditFilter: AuditLogFilter
  configBackupExport: ConfigBackupExport | null
  configBackupPreview: ConfigImportPreview | null
  configBackupBusy: boolean
  ecosystemImportOpen: boolean
  ecosystemItems: EcosystemImportItem[]
  ecosystemAiHint: string | null
  ecosystemScanning: boolean
  ecosystemImporting: boolean
  ecosystemLastResult: EcosystemImportSummary | null
  thirdPartyNotices: ThirdPartyNotices | null
  thirdPartyNoticesLoading: boolean
  thirdPartyNoticesError: string | null
  archivedSessions: SessionSummary[]
  archivedSessionsLoading: boolean

  refreshStorageSummary: () => Promise<StorageSummary | null>
  cleanStorage: (targets: StorageCleanupTarget[]) => Promise<boolean>
  loadAuditLog: (opts?: { filter?: AuditLogFilter; append?: boolean; limit?: number }) => Promise<void>
  setAuditFilter: (filter: AuditLogFilter) => void
  exportConfigBackup: (opts?: { silentToast?: boolean }) => Promise<ConfigBackupExport | null>
  previewConfigBackupImport: (payloadJson: string, mode: ConfigImportMode) => Promise<ConfigImportPreview | null>
  applyConfigBackupImport: (payloadJson: string, mode: ConfigImportMode) => Promise<boolean>
  clearConfigBackupPreview: () => void
  setEcosystemImportOpen: (open: boolean) => void
  scanEcosystemConfigs: (workspaceScopeId?: WorkspaceScopeId | null) => Promise<EcosystemImportItem[]>
  applyEcosystemImport: (opts: {
    workspaceScopeId?: WorkspaceScopeId | null
    selectedItemIds: string[]
    overwriteConflicts: boolean
  }) => Promise<EcosystemImportSummary | null>
  loadThirdPartyNotices: () => Promise<ThirdPartyNotices | null>
  openWorkspaceInEditor: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath?: string) => Promise<boolean>
  openWorkspaceInTerminal: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath?: string) => Promise<boolean>
  refreshArchivedSessions: () => Promise<SessionSummary[]>
  unarchiveSession: (sessionId: SessionId) => Promise<SessionSummary | null>
  ensureBoundSessionForScope: (scopeId: WorkspaceScopeId) => Promise<SessionId | null>
  openProjectInBuiltinIde: (scopeId: WorkspaceScopeId) => Promise<boolean>
  openProjectInExternalEditor: (scopeId: WorkspaceScopeId) => Promise<boolean>
  openProjectInTerminal: (scopeId: WorkspaceScopeId) => Promise<boolean>
  resetSettingsOpsTransient: () => void
}

export function createSettingsOpsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): SettingsOpsSlice {
  let storageSeq = 0
  let auditSeq = 0
  let ecoScanSeq = 0
  let noticesSeq = 0
  let archivedSessionsSeq = 0
  let backupPreviewSeq = 0
  let backupPreviewInFlight = false
  let configBackupPreviewMeta: { payloadJson: string; mode: ConfigImportMode } | null = null
  const ideActions = createProjectIdeActionController(set, get)

  const notifyErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    return pe
  }

  return {
    storageSummary: null,
    storageLoading: false,
    storageCleaning: false,
    auditEntries: [],
    auditNextBeforeMs: null,
    auditHasMore: false,
    auditLoading: false,
    auditFilter: {},
    configBackupExport: null,
    configBackupPreview: null,
    configBackupBusy: false,
    ecosystemImportOpen: false,
    ecosystemItems: [],
    ecosystemAiHint: null,
    ecosystemScanning: false,
    ecosystemImporting: false,
    ecosystemLastResult: null,
    thirdPartyNotices: null,
    thirdPartyNoticesLoading: false,
    thirdPartyNoticesError: null,
    archivedSessions: [],
    archivedSessionsLoading: false,

    refreshStorageSummary: async () => {
      const client = get().client
      const seq = ++storageSeq
      set({ storageLoading: true } as Partial<T>)
      try {
        const res = await client.query({ op: 'get_storage_summary' })
        if (get().client !== client || seq !== storageSeq) return null
        if (res.op === 'storage_summary') {
          set({ storageSummary: res.summary, storageLoading: false } as Partial<T>)
          return res.summary
        }
        set({ storageLoading: false } as Partial<T>)
        return null
      } catch (err) {
        if (get().client !== client || seq !== storageSeq) return null
        set({ storageLoading: false } as Partial<T>)
        notifyErr(err)
        return null
      }
    },

    cleanStorage: async (targets) => {
      if (get().storageCleaning) return false
      const safeTargets = Array.from(new Set(targets.filter((t) => ALLOWED_CLEANUP_TARGETS.has(t))))
      if (safeTargets.length === 0) return false
      const client = get().client
      set({ storageCleaning: true } as Partial<T>)
      try {
        const res = await client.command({ op: 'clean_storage', targets: safeTargets })
        if (get().client !== client) return false
        set({ storageCleaning: false } as Partial<T>)
        if (res.op === 'storage_cleaned') {
          set({ storageSummary: res.summary } as Partial<T>)
          get().pushToast({
            tone: 'ok',
            text: i18n.t('storage.cleanedToast', { size: formatBytes(res.freed_bytes), count: res.removed_files }),
          })
          return true
        }
        return false
      } catch (err) {
        if (get().client !== client) return false
        set({ storageCleaning: false } as Partial<T>)
        notifyErr(err)
        return false
      }
    },

    loadAuditLog: async (opts) => {
      const client = get().client
      const seq = ++auditSeq
      const filter = opts?.filter ?? get().auditFilter
      const append = Boolean(opts?.append)
      const beforeMs = append ? get().auditNextBeforeMs : null
      const limit = opts?.limit ?? 25
      set({ auditLoading: true, auditFilter: filter } as Partial<T>)
      try {
        const res = await client.query({
          op: 'query_audit_log',
          filter,
          before_ms: beforeMs,
          limit,
        })
        if (get().client !== client || seq !== auditSeq) return
        if (res.op === 'audit_log_page') {
          set((s) => ({
            auditEntries: append ? [...s.auditEntries, ...res.entries] : res.entries,
            auditNextBeforeMs: res.next_before_ms ?? null,
            auditHasMore: res.has_more,
            auditLoading: false,
          }) as Partial<T>)
          return
        }
        set({ auditLoading: false } as Partial<T>)
      } catch (err) {
        if (get().client !== client || seq !== auditSeq) return
        set({ auditLoading: false } as Partial<T>)
        notifyErr(err)
      }
    },

    setAuditFilter: (filter) => {
      set({ auditFilter: filter } as Partial<T>)
    },

    exportConfigBackup: async (opts) => {
      const client = get().client
      set({ configBackupBusy: true } as Partial<T>)
      try {
        const res = await client.query({ op: 'export_config_backup' })
        if (get().client !== client) return null
        set({ configBackupBusy: false } as Partial<T>)
        if (res.op === 'config_backup_exported') {
          set({ configBackupExport: res.backup } as Partial<T>)
          if (!opts?.silentToast) {
            get().pushToast({ tone: 'ok', text: i18n.t('storage.backupExportedToast') })
          }
          return res.backup
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        set({ configBackupBusy: false } as Partial<T>)
        notifyErr(err)
        return null
      }
    },

    previewConfigBackupImport: async (payloadJson, mode) => {
      const client = get().client
      const seq = ++backupPreviewSeq
      backupPreviewInFlight = true
      configBackupPreviewMeta = null
      set({ configBackupBusy: true, configBackupPreview: null } as Partial<T>)
      try {
        const res = await client.query({
          op: 'preview_config_backup_import',
          payload_json: payloadJson,
          mode,
        })
        if (get().client !== client || seq !== backupPreviewSeq) return null
        backupPreviewInFlight = false
        set({ configBackupBusy: false } as Partial<T>)
        if (res.op === 'config_backup_preview') {
          configBackupPreviewMeta = { payloadJson, mode }
          set({ configBackupPreview: res.preview } as Partial<T>)
          return res.preview
        }
        return null
      } catch (err) {
        if (get().client !== client || seq !== backupPreviewSeq) return null
        backupPreviewInFlight = false
        set({ configBackupBusy: false } as Partial<T>)
        notifyErr(err)
        return null
      }
    },

    applyConfigBackupImport: async (payloadJson, mode) => {
      const state = get()
      const client = state.client
      const preview = state.configBackupPreview
      const previewMatches =
        preview != null &&
        configBackupPreviewMeta?.payloadJson === payloadJson &&
        configBackupPreviewMeta?.mode === mode
      const needsNative = shouldRouteConfigBackupImportNative(
        mode,
        previewMatches ? preview.requires_host_approval : undefined,
      )
      set({ configBackupBusy: true } as Partial<T>)
      if (needsNative) get().beginNativePrompt()
      try {
        const req = {
          op: 'apply_config_backup_import' as const,
          payload_json: payloadJson,
          mode,
          host_approval_receipt_id: null,
        }
        const res = needsNative
          ? await requireNativeCommand(client, 'apply_config_backup_import')(req)
          : await client.command(req)
        if (get().client !== client) return false
        set({ configBackupBusy: false } as Partial<T>)
        if (res.op === 'config_backup_imported') {
          backupPreviewSeq += 1
          backupPreviewInFlight = false
          configBackupPreviewMeta = null
          set({ configBackupPreview: null } as Partial<T>)
          void get().refreshAppSettings()
          void get().refreshW3Core()
          get().pushToast({
            tone: 'ok',
            text: i18n.t('storage.backupImportedToast', {
              bots: res.bots_imported,
              groups: res.groups_imported,
              services: res.services_imported,
            }),
          })
          return true
        }
        return false
      } catch (err) {
        if (get().client !== client) return false
        set({ configBackupBusy: false } as Partial<T>)
        notifyErr(err)
        return false
      } finally {
        if (needsNative) get().endNativePrompt()
      }
    },

    clearConfigBackupPreview: () => {
      backupPreviewSeq += 1
      configBackupPreviewMeta = null
      const wasPreviewing = backupPreviewInFlight
      backupPreviewInFlight = false
      set({
        configBackupPreview: null,
        ...(wasPreviewing ? { configBackupBusy: false } : {}),
      } as Partial<T>)
    },

    setEcosystemImportOpen: (open) => {
      if (!open) {
        ecoScanSeq += 1
      }
      set({
        ecosystemImportOpen: open,
        ...(open ? { ecosystemLastResult: null } : { ecosystemScanning: false }),
      } as Partial<T>)
    },

    scanEcosystemConfigs: async (workspaceScopeId = null) => {
      const client = get().client
      const seq = ++ecoScanSeq
      set({ ecosystemScanning: true, ecosystemLastResult: null } as Partial<T>)
      try {
        const res = await client.query({
          op: 'scan_ecosystem_configs',
          workspace_scope_id: workspaceScopeId,
        })
        if (get().client !== client || seq !== ecoScanSeq) return []
        if (res.op === 'ecosystem_scan_result') {
          set({
            ecosystemItems: res.items,
            ecosystemAiHint: res.ai_conflict_hint ?? null,
            ecosystemScanning: false,
          } as Partial<T>)
          return res.items
        }
        set({ ecosystemScanning: false } as Partial<T>)
        return []
      } catch (err) {
        if (get().client !== client || seq !== ecoScanSeq) return []
        set({ ecosystemScanning: false } as Partial<T>)
        notifyErr(err)
        return []
      }
    },

    applyEcosystemImport: async ({ workspaceScopeId = null, selectedItemIds, overwriteConflicts }) => {
      if (selectedItemIds.length === 0) return null
      const state = get()
      const client = state.client
      const selectedSet = new Set(selectedItemIds)
      const selectedItems = state.ecosystemItems.filter((item) => selectedSet.has(item.item_id))
      const needsNative = shouldRouteEcosystemImportNative(
        selectedItems.length === selectedItemIds.length ? selectedItems : null,
        overwriteConflicts,
      )
      set({ ecosystemImporting: true } as Partial<T>)
      if (needsNative) get().beginNativePrompt()
      try {
        const req = {
          op: 'apply_ecosystem_import' as const,
          workspace_scope_id: workspaceScopeId,
          selected_item_ids: selectedItemIds,
          overwrite_conflicts: overwriteConflicts,
          host_approval_receipt_id: null,
        }
        const res = needsNative
          ? await requireNativeCommand(client, 'apply_ecosystem_import')(req)
          : await client.command(req)
        if (get().client !== client) return null
        set({ ecosystemImporting: false } as Partial<T>)
        if (res.op === 'ecosystem_imported') {
          const summary: EcosystemImportSummary = {
            importedCount: res.imported_count,
            skippedCount: res.skipped_count,
            pendingKeychainBindings: res.pending_keychain_bindings,
          }
          set({ ecosystemLastResult: summary } as Partial<T>)
          void get().refreshMcpServers(null)
          void get().refreshSkills(null, null)
          void get().refreshSlashCommands(workspaceScopeId, null)
          return summary
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        set({ ecosystemImporting: false } as Partial<T>)
        notifyErr(err)
        return null
      } finally {
        if (needsNative) get().endNativePrompt()
      }
    },

    loadThirdPartyNotices: async () => {
      const client = get().client
      if (!client.readThirdPartyNotices) return null
      const seq = ++noticesSeq
      set({ thirdPartyNoticesLoading: true, thirdPartyNoticesError: null } as Partial<T>)
      try {
        const notices = await client.readThirdPartyNotices()
        if (get().client !== client || seq !== noticesSeq) return null
        set({ thirdPartyNotices: notices, thirdPartyNoticesLoading: false } as Partial<T>)
        return notices
      } catch (err) {
        if (get().client !== client || seq !== noticesSeq) return null
        const pe = normalizeProtocolError(err)
        set({ thirdPartyNoticesLoading: false, thirdPartyNoticesError: formatProtocolErrorMessage(pe) } as Partial<T>)
        return null
      }
    },

    openWorkspaceInEditor: async (sessionId, scopeId, relPath = '.') => {
      const client = get().client
      if (!client.openInEditor) {
        get().pushToast({ tone: 'info', text: i18n.t('ide.desktopOnlyAction') })
        return false
      }
      try {
        await client.openInEditor({ sessionId, scopeId, relPath })
        if (client.mode === 'demo') {
          get().pushToast({ tone: 'info', text: i18n.t('ide.openWithDemoToast', { path: relPath }) })
        }
        return true
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    openWorkspaceInTerminal: async (sessionId, scopeId, relPath = '.') => {
      const client = get().client
      if (!client.openInTerminal) {
        get().pushToast({ tone: 'info', text: i18n.t('ide.desktopOnlyAction') })
        return false
      }
      try {
        await client.openInTerminal({ sessionId, scopeId, relPath })
        if (client.mode === 'demo') {
          get().pushToast({ tone: 'info', text: i18n.t('projects.openTerminalDemoToast') })
        }
        return true
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    refreshArchivedSessions: async () => {
      const client = get().client
      const seq = ++archivedSessionsSeq
      set({ archivedSessionsLoading: true } as Partial<T>)
      try {
        const res = await client.query({
          op: 'list_sessions',
          search: null,
          limit: null,
          include_archived: true,
        })
        if (get().client !== client || seq !== archivedSessionsSeq) return []
        if (res.op === 'session_list') {
          const archived = res.sessions
            .filter((s) => Boolean(s.archived))
            .sort((a, b) => b.updated_at_ms - a.updated_at_ms)
          set({ archivedSessions: archived, archivedSessionsLoading: false } as Partial<T>)
          return archived
        }
        set({ archivedSessionsLoading: false } as Partial<T>)
        return []
      } catch (err) {
        if (get().client !== client || seq !== archivedSessionsSeq) return []
        set({ archivedSessionsLoading: false } as Partial<T>)
        notifyErr(err)
        return []
      }
    },

    unarchiveSession: async (sessionId) => {
      const client = get().client
      const updated = await get().updateSessionMeta(sessionId, { archived: false })
      if (!updated || get().client !== client) return null
      await get().refreshArchivedSessions()
      if (get().client !== client) return updated
      get().pushToast({
        tone: 'ok',
        text: i18n.t('sessions.restoredToast', { title: updated.title }),
      })
      return updated
    },

    ensureBoundSessionForScope: (scopeId) => ideActions.ensureBoundSessionForScope(scopeId),
    openProjectInBuiltinIde: (scopeId) => ideActions.openProjectInBuiltinIde(scopeId),
    openProjectInExternalEditor: (scopeId) => ideActions.openProjectInExternalEditor(scopeId),
    openProjectInTerminal: (scopeId) => ideActions.openProjectInTerminal(scopeId),

    resetSettingsOpsTransient: () => {
      storageSeq += 1
      auditSeq += 1
      ecoScanSeq += 1
      noticesSeq += 1
      archivedSessionsSeq += 1
      backupPreviewSeq += 1
      backupPreviewInFlight = false
      configBackupPreviewMeta = null
      ideActions.resetTransient()
      set({
        storageSummary: null,
        storageLoading: false,
        storageCleaning: false,
        auditEntries: [],
        auditNextBeforeMs: null,
        auditHasMore: false,
        auditLoading: false,
        auditFilter: {},
        configBackupExport: null,
        configBackupPreview: null,
        configBackupBusy: false,
        ecosystemImportOpen: false,
        ecosystemItems: [],
        ecosystemAiHint: null,
        ecosystemScanning: false,
        ecosystemImporting: false,
        ecosystemLastResult: null,
        thirdPartyNotices: null,
        thirdPartyNoticesLoading: false,
        thirdPartyNoticesError: null,
        archivedSessions: [],
        archivedSessionsLoading: false,
      } as unknown as Partial<T>)
    },
  }
}
