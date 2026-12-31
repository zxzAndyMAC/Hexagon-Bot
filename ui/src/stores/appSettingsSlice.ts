// Wave 3.2A / D41 Global AppSettings, System Permissions, Shell PATH, Notifications & Extensibility Slice.
// Enforces frozen R5 & §七 contracts:
// - NEVER switches channels on failure (no fallback retry from nativeCommand -> command or vice versa)
// - On UpdateAppSettings error, re-reads authoritative GetAppSettings and NEVER auto-resends
// - `hex_notification_context` always sends required `sessionId` and omits undefined booleans (never `null`)
import type {
  AppSettings,
  AppSettingsPatch,
  BotId,
  CommandRequest,
  LifecycleHookSpecSummary,
  McpServerId,
  McpServerTransportSpec,
  ModelRoute,
  SafeU64,
  SecretRefDescriptor,
  SessionId,
  SkillScope,
  SlashCommandSummary,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  normalizeProtocolError,
  requireNativeCommand,
  shouldRouteAppSettingsNative,
  type ShellPathStatus,
  type SystemPermissionKind,
} from '@/transport'
import { nextW3CommandId, readW3Storage, writeW3Storage } from './storage'
import type { AppSettingsSlice, NotificationPrefs, W3Slice, W3SliceHost } from './w3Types'

// Local narrow compat types aligned byte-for-byte with W_B `CommandRequest::DeleteSkill` / `CommandResponse::SkillDeleted`.
export interface DeleteSkillCommandCompat {
  op: 'delete_skill'
  name: string
  scope: SkillScope
}

export interface SkillDeletedResponseCompat {
  op: 'skill_deleted'
  name: string
  scope: SkillScope
}

function isSameSkillScope(a: SkillScope, b: SkillScope): boolean {
  if (a.kind !== b.kind) return false
  if (a.kind === 'workspace' && b.kind === 'workspace') return a.workspace_scope_id === b.workspace_scope_id
  if (a.kind === 'bot' && b.kind === 'bot') return a.bot_id === b.bot_id
  return true
}

const DEFAULT_APP_SETTINGS: AppSettings = {
  default_autonomy_tier: 'l1',
  apfs_external_cache_enabled: false,
  require_hook_sha256_verification: true,
  anti_poisoning_guard_enabled: true,
  update_check_cadence: 'daily',
  low_battery_guard_enabled: true,
  completion_sound_enabled: true,
  default_auto_compact_threshold_pct: 80,
  image_generation_route: null,
  send_shortcut_mode: 'enter',
  spend_guardrails: {
    daily_warn_micro_usd: null,
    daily_hard_cap_micro_usd: null,
    monthly_hard_cap_micro_usd: null,
    max_tool_steps_per_turn: 32,
    group_loop_breaker_enabled: true,
  },
  close_to_tray: true,
  launch_at_login: false,
  preferred_editor: null,
  preferred_terminal: null,
  native_execution_mode: 'tier2_local_login_direct',
}

const DEFAULT_NOTIFICATION_PREFS: NotificationPrefs = {
  muteTurn: false,
  muteNeedsYou: false,
  mutedSessions: {},
}

export const SKILL_NAME_RE = /^[a-z0-9_-]{1,128}$/
export const MAX_SKILL_TRIGGER_BYTES = 512

function hasAsciiControlChar(raw: string): boolean {
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return true
  }
  return false
}

/**
 * Client-side pre-validation aligned with `manifests::identity` & `hex-desktop::rpc::CreateSkill`:
 * returns a localized i18n key when invalid, or `null` when valid.
 */
export function validateSkillDraftInput(input: {
  name: string
  trigger_description: string
  body_markdown: string
}): 'skills.validationNameInvalid' | 'skills.validationTriggerInvalid' | 'skills.validationBodyInvalid' | null {
  const trimmedName = input.name.trim()
  if (!SKILL_NAME_RE.test(trimmedName)) {
    return 'skills.validationNameInvalid'
  }
  const trimmedTrigger = input.trigger_description.trim()
  const triggerBytes = new TextEncoder().encode(trimmedTrigger).length
  if (triggerBytes > MAX_SKILL_TRIGGER_BYTES || hasAsciiControlChar(trimmedTrigger)) {
    return 'skills.validationTriggerInvalid'
  }
  if (!input.body_markdown.trim() || input.body_markdown.includes('\0')) {
    return 'skills.validationBodyInvalid'
  }
  return null
}

export function createAppSettingsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): AppSettingsSlice {
  const notifyErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    return pe
  }

  return {
    appSettings: DEFAULT_APP_SETTINGS,
    appSettingsLoaded: false,
    appSettingsSaving: false,
    systemPermissions: [],
    systemPermissionsLoading: false,
    shellPathStatus: null,
    notificationPrefs: readW3Storage<NotificationPrefs>('notificationPrefs', DEFAULT_NOTIFICATION_PREFS),
    skillCreateError: null,
    clearSkillCreateError: () => set({ skillCreateError: null } as Partial<T>),

    refreshAppSettings: async () => {
      try {
        const res = await get().client.query({ op: 'get_app_settings' })
        if (res.op === 'app_settings') {
          set({
            appSettings: res.settings,
            appSettingsLoaded: true,
            autonomyLevel: res.settings.default_autonomy_tier ?? get().autonomyLevel,
          } as Partial<T>)
        }
      } catch {
        // Leave existing settings intact if daemon is unavailable
      }
    },

    updateAppSettings: async (patch: AppSettingsPatch) => {
      const state = get()
      const client = state.client
      // B4 fail-closed: pass null until authoritative settings have loaded so >= L2 / spend_guardrails route native.
      const needsNative = shouldRouteAppSettingsNative(state.appSettingsLoaded ? state.appSettings : null, patch)
      set({ appSettingsSaving: true } as Partial<T>)
      if (needsNative) get().beginNativePrompt()
      try {
        const req = {
          op: 'update_app_settings' as const,
          patch,
          host_approval_receipt_id: null,
        }
        // Strict single-channel fail-closed dispatch: NEVER fallback/switch channel when nativeCommand is missing or fails!
        const res = needsNative
          ? await requireNativeCommand(client, 'update_app_settings')(req)
          : await client.command(req)

        set({ appSettingsSaving: false } as Partial<T>)
        if (res.op === 'app_settings_updated') {
          set({
            appSettings: res.settings,
            appSettingsLoaded: true,
            autonomyLevel: res.settings.default_autonomy_tier ?? state.autonomyLevel,
          } as Partial<T>)
          return res.settings
        }
        return null
      } catch (err) {
        set({ appSettingsSaving: false } as Partial<T>)
        const pe = notifyErr(err)
        // Frozen R5 contract: daemon settings may already be persisted on error (e.g. launch_at_login
        // OS registration failure -> backend_unavailable); re-read GetAppSettings and NEVER auto-resend.
        if (pe.code !== 'user_cancelled') {
          void get().refreshAppSettings()
        }
        return null
      } finally {
        if (needsNative) get().endNativePrompt()
      }
    },

    setImageGenerationRoute: async (route: ModelRoute | null) => {
      try {
        const res = await get().client.command({
          op: 'set_image_generation_route',
          command_id: nextW3CommandId('img-route'),
          route,
        })
        if (res.op === 'image_generation_route_updated') {
          set((s) => ({
            appSettings: { ...s.appSettings, image_generation_route: res.route ?? null },
          }) as Partial<T>)
          await get().refreshServices()
          get().pushToast({ tone: 'ok', text: i18n.t('providers.imageRouteUpdated') })
          return true
        }
        return false
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    refreshSystemPermissions: async () => {
      const client = get().client
      if (!client.getSystemPermissionsStatus) return []
      set({ systemPermissionsLoading: true } as Partial<T>)
      try {
        const rows = await client.getSystemPermissionsStatus()
        set({ systemPermissions: rows, systemPermissionsLoading: false } as Partial<T>)
        return rows
      } catch (err) {
        set({ systemPermissionsLoading: false } as Partial<T>)
        notifyErr(err)
        return get().systemPermissions
      }
    },

    requestSystemPermission: async (kind: SystemPermissionKind) => {
      const client = get().client
      if (!client.requestSystemPermission) return null
      get().beginNativePrompt()
      try {
        const updated = await client.requestSystemPermission(kind)
        set((s) => ({
          systemPermissions: s.systemPermissions.some((r) => r.kind === updated.kind)
            ? s.systemPermissions.map((r) => (r.kind === updated.kind ? updated : r))
            : [...s.systemPermissions, updated],
        }) as Partial<T>)
        return updated
      } catch (err) {
        notifyErr(err)
        return null
      } finally {
        get().endNativePrompt()
      }
    },

    openSystemPermissionSettings: async (kind: SystemPermissionKind) => {
      const client = get().client
      if (!client.openSystemPermissionSettings) return
      try {
        await client.openSystemPermissionSettings(kind)
      } catch (err) {
        notifyErr(err)
      }
    },

    refreshShellPathStatus: async (): Promise<ShellPathStatus | null> => {
      const client = get().client
      if (!client.getShellPathStatus) return null
      try {
        const status = await client.getShellPathStatus()
        set({ shellPathStatus: status } as Partial<T>)
        return status
      } catch {
        return get().shellPathStatus
      }
    },

    updateNotificationPrefs: async (patch: Partial<NotificationPrefs>) => {
      const prev = get().notificationPrefs
      const next: NotificationPrefs = {
        muteTurn: patch.muteTurn ?? prev.muteTurn,
        muteNeedsYou: patch.muteNeedsYou ?? prev.muteNeedsYou,
        mutedSessions: patch.mutedSessions ?? prev.mutedSessions,
      }
      writeW3Storage('notificationPrefs', next)
      set({ notificationPrefs: next } as Partial<T>)
      const activeId = get().activeSessionId
      await get().syncNotificationContext(activeId)
    },

    toggleSessionNotificationMute: async (sessionId: SessionId) => {
      const prev = get().notificationPrefs
      const nextMuted = { ...prev.mutedSessions, [sessionId]: !prev.mutedSessions[sessionId] }
      if (!nextMuted[sessionId]) delete nextMuted[sessionId]
      await get().updateNotificationPrefs({ mutedSessions: nextMuted })
    },

    syncNotificationContext: async (sessionId: SessionId | null) => {
      const client = get().client
      if (!client.setNotificationContext) return
      const prefs = get().notificationPrefs
      const sessionMuted = Boolean(sessionId && prefs.mutedSessions[sessionId])
      try {
        await client.setNotificationContext({
          sessionId,
          muteTurn: Boolean(prefs.muteTurn || sessionMuted),
          muteNeedsYou: Boolean(prefs.muteNeedsYou || sessionMuted),
        })
      } catch {
        // Non-fatal notification context sync
      }
    },

    addMcpServer: async (input: {
      name: string
      transport: McpServerTransportSpec
      workspace_scope_id?: WorkspaceScopeId | null
      shared_across_sessions?: boolean
      idle_timeout_ms?: SafeU64 | null
      max_rss_bytes?: SafeU64 | null
      secret_refs?: SecretRefDescriptor[]
    }) => {
      const client = get().client
      get().beginNativePrompt()
      try {
        const req = {
          op: 'add_mcp_server' as const,
          name: input.name.trim(),
          transport: input.transport,
          workspace_scope_id: input.workspace_scope_id ?? null,
          shared_across_sessions: input.shared_across_sessions ?? true,
          idle_timeout_ms: input.idle_timeout_ms ?? null,
          max_rss_bytes: input.max_rss_bytes ?? null,
          secret_refs: input.secret_refs ?? [],
          host_approval_receipt_id: null,
        }
        // ALWAYS route AddMcpServer to hex_native_command (fail-closed if unavailable).
        const res = await requireNativeCommand(client, 'add_mcp_server')(req)
        if (res.op === 'mcp_server_added') {
          await get().refreshMcpServers(null)
          get().pushToast({ tone: 'ok', text: i18n.t('mcp.addedToast', { name: res.server.name }) })
          return res.server
        }
        return null
      } catch (err) {
        notifyErr(err)
        return null
      } finally {
        get().endNativePrompt()
      }
    },

    removeMcpServer: async (serverId: McpServerId) => {
      try {
        const res = await get().client.command({ op: 'remove_mcp_server', server_id: serverId })
        if (res.op === 'mcp_server_removed') {
          await get().refreshMcpServers(null)
          get().pushToast({ tone: 'ok', text: i18n.t('mcp.removedToast') })
          return true
        }
        return false
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    createSkill: async (input: {
      name: string
      trigger_description: string
      scope: SkillScope
      body_markdown: string
      slash_command?: SlashCommandSummary | null
      lifecycle_hook?: LifecycleHookSpecSummary | null
    }) => {
      set({ skillCreateError: null } as Partial<T>)
      const validationErrKey = validateSkillDraftInput(input)
      if (validationErrKey) {
        const msg = i18n.t(validationErrKey)
        set({ skillCreateError: msg } as Partial<T>)
        get().pushToast({ tone: 'err', text: msg })
        return null
      }
      const trimmedName = input.name.trim()
      const client = get().client
      get().beginNativePrompt()
      try {
        const req = {
          op: 'create_skill' as const,
          name: trimmedName,
          trigger_description: input.trigger_description.trim() || trimmedName,
          scope: input.scope,
          body_markdown: input.body_markdown,
          slash_command: input.slash_command ?? null,
          lifecycle_hook: input.lifecycle_hook ?? null,
          host_approval_receipt_id: null,
        }
        // ALWAYS route CreateSkill to hex_native_command (fail-closed if unavailable).
        const res = await requireNativeCommand(client, 'create_skill')(req)
        if (res.op === 'skill_created') {
          set({ skillCreateError: null } as Partial<T>)
          await get().refreshSkills()
          get().pushToast({ tone: 'ok', text: i18n.t('skills.createdToast', { name: res.skill.name }) })
          return res.skill
        }
        return null
      } catch (err) {
        const pe = notifyErr(err)
        if (pe.code !== 'user_cancelled') {
          set({ skillCreateError: formatProtocolErrorMessage(pe) } as Partial<T>)
        }
        return null
      } finally {
        get().endNativePrompt()
      }
    },

    deleteSkill: async (name: string, scope: SkillScope) => {
      const trimmedName = name.trim()
      if (!trimmedName) return 'failed'
      const client = get().client
      try {
        const req: DeleteSkillCommandCompat = {
          op: 'delete_skill',
          name: trimmedName,
          scope,
        }
        const res = (await client.command(req as unknown as CommandRequest)) as
          | SkillDeletedResponseCompat
          | { op?: string }
          | null
        if (get().client !== client) return 'failed'
        if (res?.op === 'skill_deleted') {
          set((s) => ({
            skillManifests: (s.skillManifests ?? []).filter(
              (sk) => !(sk.name === trimmedName && isSameSkillScope(sk.scope, scope)),
            ),
          }) as Partial<T>)
          await get().refreshSkills()
          get().pushToast({ tone: 'ok', text: i18n.t('skills.deletedToast', { name: trimmedName }) })
          return 'deleted'
        }
        return 'failed'
      } catch (err) {
        const pe = normalizeProtocolError(err)
        if (pe.code === 'conflict') {
          get().pushToast({
            tone: 'err',
            code: 'conflict',
            text: i18n.t('skills.deleteConflictBound', { name: trimmedName }),
          })
          return 'conflict'
        }
        if (pe.code === 'not_found') {
          get().pushToast({
            tone: 'err',
            code: 'not_found',
            text: i18n.t('skills.deleteNotFound', { name: trimmedName }),
          })
          return 'not_found'
        }
        notifyErr(err)
        return 'failed'
      }
    },

    dedupeMemories: async (opts?: { workspace_scope_id?: WorkspaceScopeId | null; bot_id?: BotId | null; dry_run?: boolean }) => {
      try {
        const res = await get().client.command({
          op: 'dedupe_memories',
          workspace_scope_id: opts?.workspace_scope_id ?? null,
          bot_id: opts?.bot_id ?? null,
          dry_run: Boolean(opts?.dry_run),
        })
        if (res.op === 'memories_deduped') {
          if (!res.dry_run) {
            await get().refreshMemories()
          }
          get().pushToast({
            tone: 'ok',
            text: i18n.t('bots.memoryDedupedToast', { count: res.removed_count + res.merged_count }),
          })
          return { removed: res.removed_count, merged: res.merged_count }
        }
        return null
      } catch (err) {
        notifyErr(err)
        return null
      }
    },
  }
}
