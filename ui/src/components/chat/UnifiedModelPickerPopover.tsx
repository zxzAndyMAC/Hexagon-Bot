// D47-3 Chat Composer Bottom Multi-Level Cascader (thin adapter over shared RouteTargetCascader).
// Preserves W1/W2 selectors (`data-backend-capsule`, `data-slot="backend-popover"`, `data-select-model`,
// `data-switch-next`, `data-switch-now`, `data-midturn-switch-actions`) with 26px compact capsule
// and enforces B3 honest effort display in `tauri` mode.
import { useMemo } from 'react'
import type { AgentBackendStatus, BotId, MidTurnSwitchPolicy } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { resolveEffectiveBotRoute } from '@/lib/botReasoningPrefs'
import { resolveAuthoritativeDefaultEffort, toDaemonWireEffort } from '@/lib/vendorReasoning'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'

export function UnifiedModelPickerPopover({
  sessionId,
  contextBotId = null,
  backends,
  activeBackend,
  activeModel,
  liveTurnActive,
  disabled = false,
  open,
  onOpenChange,
  onCloseAutoFocus,
  onSelect,
}: {
  sessionId: string | null
  contextBotId?: BotId | null
  backends: AgentBackendStatus[]
  activeBackend: AgentBackendStatus | null
  activeModel: string
  liveTurnActive: boolean
  disabled?: boolean
  open: boolean
  onOpenChange: (open: boolean) => void
  onCloseAutoFocus?: (e: Event) => void
  onSelect: (
    backendId: string,
    modelId: string,
    policy: MidTurnSwitchPolicy,
    effort?: string | null,
  ) => void
}) {
  const clientMode = useAppStore((s) => s.client.mode)
  const reasoningBySession = useAppStore((s) => s.reasoningEffortBySession)
  const activeModelSelectionBySession = useAppStore((s) => s.activeModelSelectionBySession)
  const sessions = useAppStore((s) => s.sessions)
  const archivedSessions = useAppStore((s) => s.archivedSessions)
  const snapshots = useAppStore((s) => s.snapshots)
  const bots = useAppStore((s) => s.bots)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const setActiveView = useAppStore((s) => s.setActiveView)

  const sessionSummary = useMemo(() => {
    if (!sessionId) return null
    return (
      sessions.find((s) => s.session_id === sessionId) ??
      snapshots[sessionId]?.summary ??
      archivedSessions.find((s) => s.session_id === sessionId) ??
      null
    )
  }, [sessions, snapshots, archivedSessions, sessionId])
  const isArchived = Boolean(sessionSummary?.archived)

  const directBot = useMemo(() => {
    const target = sessionSummary?.target
    if (!target || target.kind !== 'direct_bot') return null
    return bots.find((b) => b.bot_id === target.bot_id) ?? null
  }, [sessionSummary, bots])

  const effectiveBot = useMemo(() => {
    if (contextBotId) return bots.find((b) => b.bot_id === contextBotId) ?? null
    return directBot
  }, [contextBotId, bots, directBot])

  const defaultBotRoute = useMemo(
    () => resolveEffectiveBotRoute(effectiveBot, fallbackChains, backends),
    [effectiveBot, fallbackChains, backends],
  )

  const activeBackendId = activeBackend?.backend_id ?? defaultBotRoute.backendId
  const activeModelDesc = useMemo(() => {
    const backend = activeBackend ?? backends.find((b) => b.backend_id === activeBackendId) ?? null
    return backend?.model_descriptors?.find((m) => m.id === activeModel) ?? null
  }, [activeBackend, backends, activeBackendId, activeModel])

  const rawSessionSelection = sessionId ? activeModelSelectionBySession[sessionId] : null
  const sessionSelection =
    rawSessionSelection && (!effectiveBot || rawSessionSelection.bot_id === effectiveBot.bot_id)
      ? rawSessionSelection
      : null
  const sessionEffortRaw = sessionId ? reasoningBySession[sessionId] : undefined

  const effectiveBotSlotEffort: string | null = useMemo(() => {
    if (!effectiveBot) return null
    const chain = fallbackChains.find((c) => c.chain_id === effectiveBot.fallback_chain_id)
    const slot = chain?.slots.find(
      (s) => s.backend_id === activeBackendId && s.model_id === activeModel,
    )
    if (slot && slot.effort != null) {
      return clientMode === 'tauri'
        ? toDaemonWireEffort(activeModelDesc, slot.effort)
        : slot.effort
    }
    return null
  }, [effectiveBot, fallbackChains, activeBackendId, activeModel, clientMode, activeModelDesc])

  const currentEffort: string | null = useMemo(() => {
    if (clientMode === 'tauri') {
      // B3 / D59 / D77 honest contract: reflect matching bot's daemon-acknowledged effort,
      // then effectiveBot's authoritative chain slot effort BEFORE falling back to model default.
      if (
        sessionSelection &&
        sessionSelection.next_turn_backend_id === activeBackendId &&
        sessionSelection.next_turn_model_id === activeModel
      ) {
        return (
          sessionSelection.next_turn_effort ??
          effectiveBotSlotEffort ??
          resolveAuthoritativeDefaultEffort(activeModelDesc)
        )
      }
      if (effectiveBotSlotEffort != null) {
        return effectiveBotSlotEffort
      }
      if (!contextBotId && sessionEffortRaw) {
        const wire = toDaemonWireEffort(activeModelDesc, sessionEffortRaw)
        if (wire) return wire
      }
      return resolveAuthoritativeDefaultEffort(activeModelDesc)
    }

    if (contextBotId) {
      if (
        sessionSelection &&
        sessionSelection.next_turn_backend_id === activeBackendId &&
        sessionSelection.next_turn_model_id === activeModel &&
        sessionSelection.next_turn_effort != null
      ) {
        return sessionSelection.next_turn_effort
      }
      if (effectiveBotSlotEffort != null) {
        return effectiveBotSlotEffort
      }
      return defaultBotRoute.backendId === activeBackendId && defaultBotRoute.modelId === activeModel
        ? defaultBotRoute.effort
        : null
    }

    if (sessionEffortRaw !== undefined) return sessionEffortRaw || null
    if (
      sessionSelection &&
      sessionSelection.next_turn_backend_id === activeBackendId &&
      sessionSelection.next_turn_model_id === activeModel
    ) {
      return sessionSelection.next_turn_effort ?? null
    }
    return defaultBotRoute.backendId === activeBackendId && defaultBotRoute.modelId === activeModel
      ? defaultBotRoute.effort
      : null
  }, [
    clientMode,
    contextBotId,
    sessionSelection,
    activeBackendId,
    activeModel,
    sessionEffortRaw,
    activeModelDesc,
    effectiveBotSlotEffort,
    defaultBotRoute,
  ])

  return (
    <RouteTargetCascader
      variant="capsule"
      strictAppliedEffort={clientMode === 'tauri'}
      backends={backends}
      backendId={activeBackendId}
      modelId={activeModel}
      effort={currentEffort}
      disabled={disabled || !sessionId || isArchived}
      liveTurnActive={liveTurnActive}
      open={open}
      onOpenChange={onOpenChange}
      onCloseAutoFocus={onCloseAutoFocus}
      onOpenSettingsProviders={() => openSettingsOnTab('providers')}
      onOpenEngines={() => setActiveView('usage')}
      popoverDataSlot="backend-popover"
      triggerDataAttrs={{ 'data-backend-capsule': '' }}
      onChange={({ backendId, modelId, effort, policy }) => {
        if (!sessionId || isArchived) return
        onSelect(backendId, modelId, policy ?? 'next_turn_only', effort)
      }}
    />
  )
}
