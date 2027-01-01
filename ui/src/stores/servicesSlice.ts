// Services, Connectors, Quotas, Keep Awake, Backend Updates, CLI & Model Selection Slice (<= 360 lines).
import type { BackendId, BackendUpdateInfo } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage, formatServiceConflictMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError, requireNativeCommand, shouldRouteTestServiceNative } from '@/transport'
import { nextW3CommandId } from './storage'
import type { ServicesSlice, W3Slice, W3SliceHost } from './w3Types'

export function createServicesSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): ServicesSlice {
  const notifyErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    const text =
      pe.code === 'conflict' ? formatServiceConflictMessage(pe.message) : formatProtocolErrorMessage(pe)
    get().pushToast({ tone: 'err', text, code: pe.code })
    return pe
  }

  const revokeUnreferencedConnectorAvatarHashes = (hashes: Iterable<string>) => {
    const state = get()
    const seen = new Set<string>()
    for (const hash of hashes) {
      if (!hash || seen.has(hash)) continue
      seen.add(hash)
      const stillReferenced =
        state.bots.some((b) => b.avatar?.hash === hash) ||
        state.groups.some((g) => g.avatar?.hash === hash) ||
        state.connectors.some((c) => c.avatar_hash === hash)
      if (!stillReferenced) {
        state.revokeCachedAvatarUrl(hash)
      }
    }
  }

  return {
    providerPresets: [],
    services: [],
    serviceModelsById: {},
    connectors: [],
    quotaWindows: [],
    quotaObservedAtMs: null,
    quotaRefreshing: false,
    lastBackendModelUsageReport: null,
    keepAwakeState: null,
    backendUpdates: [],
    backendUpdatePlans: {},
    backendUpdateLogs: {},
    backendUpdatingId: null,
    cliStatus: 'unavailable',
    cliStatusDetail: null,
    notificationsEnabled: false,
    agentOptionsByBot: {},
    activeModelSelectionBySession: {},
    serviceEnrollmentPending: false,
    connectorAuthPendingId: null,

    refreshServices: async () => {
      try {
        const [presetsRes, svcRes] = await Promise.all([
          get().client.query({ op: 'list_provider_presets' }).catch(() => null),
          get().client.query({ op: 'list_services' }),
        ])
        set((s) => ({
          providerPresets:
            presetsRes && presetsRes.op === 'provider_preset_list' ? presetsRes.presets : s.providerPresets,
          services: svcRes.op === 'service_list' ? svcRes.services : s.services,
        }) as Partial<T>)
      } catch (err) {
        notifyErr(err)
      }
    },

    prepareService: async (draft, targetServiceId = null, expectedRev = null) => {
      try {
        const res = await get().client.command({
          op: 'prepare_service',
          draft,
          target_service_id: targetServiceId,
          expected_rev: expectedRev,
        })
        return res.op === 'service_prepared' ? res.prepared : null
      } catch (err) {
        notifyErr(err)
        return null
      }
    },

    beginCredentialEnrollment: async (draftId) => {
      const client = get().client
      set({ serviceEnrollmentPending: true } as Partial<T>)
      get().beginNativePrompt()
      try {
        const invoke = requireNativeCommand(client, 'begin_credential_enrollment')
        const res = await invoke({ op: 'begin_credential_enrollment', draft_id: draftId })
        set({ serviceEnrollmentPending: false } as Partial<T>)
        return res.op === 'credential_enrollment_started' ? res.challenge : null
      } catch (err) {
        set({ serviceEnrollmentPending: false } as Partial<T>)
        notifyErr(err)
        return null
      } finally {
        get().endNativePrompt()
      }
    },

    createService: async (draftId, credentialReceiptId = null, enabled = true) => {
      try {
        const res = await get().client.command({
          op: 'create_service',
          command_id: nextW3CommandId('svc-create'),
          draft_id: draftId,
          credential_receipt_id: credentialReceiptId,
          enabled,
        })
        if (res.op === 'service_saved') {
          set((s) => ({
            services: [res.service, ...s.services.filter((x) => x.id !== res.service.id)],
          }) as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('providers.savedToast', { name: res.service.name }) })
          return res.service
        }
        return null
      } catch (err) {
        notifyErr(err)
        return null
      }
    },

    updateService: async (serviceId, expectedRev, draftId, credentialReceiptId = null) => {
      try {
        const res = await get().client.command({
          op: 'update_service',
          command_id: nextW3CommandId('svc-update'),
          service_id: serviceId,
          expected_rev: expectedRev,
          draft_id: draftId,
          credential_receipt_id: credentialReceiptId,
        })
        if (res.op === 'service_saved') {
          set((s) => ({
            services: s.services.map((x) => (x.id === res.service.id ? res.service : x)),
          }) as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('providers.savedToast', { name: res.service.name }) })
          return res.service
        }
        return null
      } catch (err) {
        notifyErr(err)
        return null
      }
    },

    setServiceEnabled: async (serviceId, expectedRev, enabled) => {
      try {
        const res = await get().client.command({
          op: 'set_service_enabled',
          command_id: nextW3CommandId('svc-toggle'),
          service_id: serviceId,
          expected_rev: expectedRev,
          enabled,
        })
        if (res.op === 'service_saved') {
          set((s) => ({
            services: s.services.map((x) => (x.id === res.service.id ? res.service : x)),
          }) as Partial<T>)
          return true
        }
        return false
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    deleteService: async (serviceId, expectedRev) => {
      try {
        const res = await get().client.command({
          op: 'delete_service',
          command_id: nextW3CommandId('svc-del'),
          service_id: serviceId,
          expected_rev: expectedRev,
        })
        if (res.op === 'service_deleted') {
          set((s) => ({ services: s.services.filter((x) => x.id !== serviceId) }) as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('providers.deletedToast') })
          return true
        }
        return false
      } catch (err) {
        const pe = normalizeProtocolError(err)
        if (pe.code === 'conflict') {
          get().pushToast({
            tone: 'err',
            text: formatServiceConflictMessage(pe.message),
            code: pe.code,
          })
          return false
        }
        notifyErr(err)
        return false
      }
    },

    testService: async (serviceOrDraftId, mode = 'catalog', modelId = null) => {
      const client = get().client
      const req = {
        op: 'test_service' as const,
        service_or_draft_id: serviceOrDraftId,
        mode,
        model_id: modelId,
      }
      const isNative = shouldRouteTestServiceNative(mode)
      if (isNative) get().beginNativePrompt()
      try {
        // §七 + backend alignment: `minimal_generation` MUST route strictly via `client.nativeCommand`
        // (NEVER silently fall back/downgrade to `client.command` or `catalog` on error/cancellation).
        // `catalog` stays strictly on `client.command`.
        let res
        if (isNative) {
          const invokeNative = requireNativeCommand(client, 'test_service')
          res = await invokeNative(req)
        } else {
          res = await client.command(req)
        }
        if (res.op === 'service_tested') {
          await get().refreshServices()
          return res.result
        }
        return null
      } catch (err) {
        notifyErr(err)
        return null
      } finally {
        if (isNative) get().endNativePrompt()
      }
    },

    fetchServiceModels: async (serviceOrDraftId) => {
      try {
        const res = await get().client.query({
          op: 'fetch_service_models',
          service_or_draft_id: serviceOrDraftId,
          cursor: null,
        })
        if (res.op === 'service_model_page') {
          set((s) => ({
            serviceModelsById: { ...s.serviceModelsById, [serviceOrDraftId]: res.page.models },
          }) as Partial<T>)
          return res.page.models
        }
        return []
      } catch (err) {
        notifyErr(err)
        return []
      }
    },

    refreshConnectors: async () => {
      try {
        const res = await get().client.query({ op: 'list_connectors' })
        if (res.op === 'connector_list') {
          const prevHashes = get()
            .connectors.map((c) => c.avatar_hash)
            .filter((h): h is string => Boolean(h))
          set({ connectors: res.connectors } as Partial<T>)
          revokeUnreferencedConnectorAvatarHashes(prevHashes)
        }
      } catch (err) {
        notifyErr(err)
      }
    },

    connectConnector: async (kind, scopes, connectorId = null) => {
      const client = get().client
      set({ connectorAuthPendingId: connectorId ?? kind } as Partial<T>)
      try {
        const prepRes = await client.command({
          op: 'prepare_connector_auth',
          connector_id: connectorId,
          kind,
          requested_scopes: scopes,
          workspace_hint: null,
        })
        if (prepRes.op !== 'connector_auth_prepared') {
          set({ connectorAuthPendingId: null } as Partial<T>)
          return null
        }
        const plan = prepRes.plan
        // Route strictly by authoritative `plan.uses_local_delegate`; `credential_receipt_id` is ALWAYS null.
        const completeReq = {
          op: 'complete_connector_auth' as const,
          command_id: nextW3CommandId('conn-auth'),
          connector_id: plan.connector_id,
          challenge_id: plan.challenge_id,
          credential_receipt_id: null,
        }
        let compRes
        if (plan.uses_local_delegate) {
          compRes = await client.command(completeReq)
        } else {
          get().beginNativePrompt()
          try {
            compRes = await requireNativeCommand(client, 'complete_connector_auth')(completeReq)
          } finally {
            get().endNativePrompt()
          }
        }
        set({ connectorAuthPendingId: null } as Partial<T>)
        if (compRes.op === 'connector_auth_completed') {
          const prevHash = get().connectors.find((c) => c.id === compRes.connector.id)?.avatar_hash ?? null
          set((s) => ({
            connectors: [...s.connectors.filter((c) => c.id !== compRes.connector.id), compRes.connector],
          }) as Partial<T>)
          if (prevHash && prevHash !== compRes.connector.avatar_hash) {
            revokeUnreferencedConnectorAvatarHashes([prevHash])
          }
          get().pushToast({ tone: 'ok', text: i18n.t('connectors.connectedToast', { name: compRes.connector.display_name }) })
          return compRes.connector
        }
        return null
      } catch (err) {
        set({ connectorAuthPendingId: null } as Partial<T>)
        notifyErr(err)
        return null
      }
    },

    disconnectConnector: async (connectorId, expectedRev) => {
      try {
        const prevHash = get().connectors.find((c) => c.id === connectorId)?.avatar_hash ?? null
        const res = await get().client.command({
          op: 'disconnect_connector',
          connector_id: connectorId,
          expected_rev: expectedRev,
        })
        if (res.op === 'connector_disconnected') {
          set((s) => ({
            connectors: s.connectors.map((c) =>
              c.id === connectorId
                ? { ...c, status: 'disconnected', account_display: null, avatar_hash: null }
                : c,
            ),
          }) as Partial<T>)
          if (prevHash) {
            revokeUnreferencedConnectorAvatarHashes([prevHash])
          }
          await get().refreshConnectors()
          get().pushToast({ tone: 'ok', text: i18n.t('connectors.disconnectedToast') })
          return true
        }
        return false
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    refreshQuotaWindows: async (backendId = null, opts?: { forceRefresh?: boolean }) => {
      const client = get().client
      set({ quotaRefreshing: true } as Partial<T>)
      try {
        const res = opts?.forceRefresh
          ? await client
              .query({ op: 'refresh_quota_windows', backend_id: backendId })
              .catch(() => client.query({ op: 'get_quota_windows', backend_id: backendId }))
          : await client.query({ op: 'get_quota_windows', backend_id: backendId })
        if (get().client !== client) return
        if (res.op === 'quota_windows') {
          set({ quotaWindows: res.windows, quotaObservedAtMs: res.observed_at_ms, quotaRefreshing: false } as Partial<T>)
          return
        }
        set({ quotaRefreshing: false } as Partial<T>)
      } catch {
        if (get().client === client) set({ quotaRefreshing: false } as Partial<T>)
      }
    },

    cacheBackendModelUsageReport: (report, dimension) => {
      if (!report) return
      const isBackendModel =
        dimension === 'backend_model' ||
        report.attribution.some((row) => row.dimension === 'backend_model')
      if (isBackendModel) {
        set({ lastBackendModelUsageReport: report } as Partial<T>)
      }
    },

    refreshKeepAwake: async () => {
      try {
        const res = await get().client.query({ op: 'get_keep_awake' })
        if (res.op === 'keep_awake') set({ keepAwakeState: res.state } as Partial<T>)
      } catch {
        // ignore
      }
    },

    setKeepAwakeMode: async (mode, ttlMs = null, reason = null) => {
      try {
        const res = await get().client.command({ op: 'set_keep_awake_mode', mode, ttl_ms: ttlMs, reason })
        if (res.op === 'keep_awake_updated') {
          set({ keepAwakeState: res.state } as Partial<T>)
          return true
        }
        return false
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    refreshBackendUpdates: (async (backendId: BackendId | null = null): Promise<BackendUpdateInfo[] | null> => {
      try {
        const res = await get().client.query({ op: 'check_backend_update', backend_id: backendId })
        if (res.op === 'backend_update_list') {
          set({ backendUpdates: res.updates } as Partial<T>)
          return res.updates
        }
        return null
      } catch (err) {
        notifyErr(err)
        return null
      }
    }) as unknown as ServicesSlice['refreshBackendUpdates'],

    prepareBackendUpdate: async (backendId) => {
      try {
        const res = await get().client.command({ op: 'prepare_backend_update', backend_id: backendId })
        if (res.op === 'backend_update_prepared') {
          set((s) => ({
            backendUpdatePlans: { ...s.backendUpdatePlans, [backendId]: res.plan },
          }) as Partial<T>)
          return res.plan
        }
        return null
      } catch (err) {
        notifyErr(err)
        return null
      }
    },

    confirmBackendUpdate: async (plan) => {
      if (!plan.runnable) return false
      const client = get().client
      if (!client.confirmBackendUpdate) {
        return false
      }
      set({ backendUpdatingId: plan.backend_id } as Partial<T>)
      let sub: Awaited<ReturnType<typeof client.subscribe>> | null = null
      let cleanedUp = false
      let doneReceived = false
      const cleanupSub = () => {
        if (cleanedUp || !sub) return
        cleanedUp = true
        const handle = sub
        sub = null
        void handle.unsubscribe().catch(() => {})
      }

      try {
        sub = await client
          .subscribe(
            { kind: 'backend_update', plan_id: plan.plan_id },
            {
              onEvent: (payload) => {
                if (payload.channel === 'backend_update_progress') {
                  const ev = payload.event
                  set((s) => ({
                    backendUpdateLogs: {
                      ...s.backendUpdateLogs,
                      [ev.backend_id]: [...(s.backendUpdateLogs[ev.backend_id] ?? []), ...ev.log_lines],
                    },
                    backendUpdatingId: ev.done ? null : s.backendUpdatingId,
                  }) as Partial<T>)
                  if (ev.done) {
                    doneReceived = true
                    cleanupSub()
                    void get().refreshBackendUpdates()
                  }
                }
              },
            },
            { sinceSeq: null },
          )
          .catch(() => null)

        if (doneReceived) {
          cleanupSub()
        }

        get().beginNativePrompt()
        let res
        try {
          res = await client.confirmBackendUpdate({
            planId: plan.plan_id,
            expectedPin: plan.expected_pin,
          })
        } finally {
          get().endNativePrompt()
        }
        if (res.op === 'backend_update_confirmed') {
          get().pushToast({ tone: 'ok', text: i18n.t('updates.startedToast') })
          if (!sub || doneReceived) {
            cleanupSub()
            set({ backendUpdatingId: null } as Partial<T>)
            if (!doneReceived) await get().refreshBackendUpdates()
          }
          return true
        }
        cleanupSub()
        set({ backendUpdatingId: null } as Partial<T>)
        return false
      } catch (err) {
        cleanupSub()
        set({ backendUpdatingId: null } as Partial<T>)
        notifyErr(err)
        return false
      }
    },

    refreshCliStatus: async () => {
      const client = get().client
      if (!client.cliStatus) return 'unavailable'
      try {
        const res = await client.cliStatus()
        set({ cliStatus: res.status, cliStatusDetail: res } as Partial<T>)
        return res.status
      } catch {
        set({ cliStatus: 'unavailable', cliStatusDetail: null } as Partial<T>)
        return 'unavailable'
      }
    },

    installCli: async () => {
      const client = get().client
      if (!client.installCli) return 'unavailable'
      try {
        const res = await client.installCli()
        set({ cliStatus: res.status, cliStatusDetail: res } as Partial<T>)
        if (res.status === 'installed') get().pushToast({ tone: 'ok', text: i18n.t('settings.cliInstalledToast') })
        return res.status
      } catch (err) {
        notifyErr(err)
        return get().cliStatus
      }
    },

    enableNotifications: async () => {
      const client = get().client
      if (!client.enableNotifications) return false
      try {
        const enabled = await client.enableNotifications()
        set({ notificationsEnabled: enabled } as Partial<T>)
        if (enabled) get().pushToast({ tone: 'ok', text: i18n.t('settings.notificationsEnabledToast') })
        return enabled
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    loadAgentOptions: async (botId, sessionId = null) => {
      try {
        const res = await get().client.query({ op: 'list_agent_options', bot_id: botId, session_id: sessionId })
        if (res.op === 'agent_options') {
          set((s) => ({
            agentOptionsByBot: { ...s.agentOptionsByBot, [botId]: res.options },
            activeModelSelectionBySession:
              sessionId && res.options.active_selection
                ? { ...s.activeModelSelectionBySession, [sessionId]: res.options.active_selection }
                : s.activeModelSelectionBySession,
          }) as Partial<T>)
          return res.options
        }
        return null
      } catch {
        return null
      }
    },

    selectTurnModel: async (sessionId, botId, backendId, modelId, effort, policy) => {
      const state = get()
      const client = state.client
      try {
        const bot = state.bots.find((b) => b.bot_id === botId)
        const botChain = bot ? state.fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id) : undefined
        const prev = state.activeModelSelectionBySession[sessionId]
        const res = await client.command({
          op: 'select_turn_model',
          session_id: sessionId,
          bot_id: botId,
          backend_id: backendId,
          model_id: modelId,
          effort,
          expected_rev: botChain?.updated_at_ms ?? prev?.rev ?? 0,
          policy,
        })
        if (get().client !== client) return null
        if (res.op === 'turn_model_selected') {
          set((s) => ({
            activeModelSelectionBySession: { ...s.activeModelSelectionBySession, [sessionId]: res.resolution },
          }) as Partial<T>)
          return res.resolution
        }
        return null
      } catch (err) {
        if (get().client === client) notifyErr(err)
        return null
      }
    },
  }
}
