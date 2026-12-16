// D47-3 Chat Composer Bottom Multi-Level Cascader (thin adapter over shared RouteTargetCascader).
// Preserves W1/W2 selectors (`data-backend-capsule`, `data-slot="backend-popover"`, `data-select-model`,
// `data-switch-next`, `data-switch-now`, `data-midturn-switch-actions`) with 26px compact capsule.
import { useMemo } from 'react'
import type { AgentBackendStatus, MidTurnSwitchPolicy } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { resolveEffectiveBotRoute } from '@/lib/botReasoningPrefs'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'

export function UnifiedModelPickerPopover({
  sessionId,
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
  const reasoningBySession = useAppStore((s) => s.reasoningEffortBySession)
  const setReasoningEffort = useAppStore((s) => s.setReasoningEffort)
  const activeModelSelectionBySession = useAppStore((s) => s.activeModelSelectionBySession)
  const sessions = useAppStore((s) => s.sessions)
  const archivedSessions = useAppStore((s) => s.archivedSessions)
  const snapshots = useAppStore((s) => s.snapshots)
  const bots = useAppStore((s) => s.bots)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)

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

  const defaultBotRoute = useMemo(
    () => resolveEffectiveBotRoute(directBot, fallbackChains, backends),
    [directBot, fallbackChains, backends],
  )

  const activeBackendId = activeBackend?.backend_id ?? defaultBotRoute.backendId
  const sessionSelection = sessionId ? activeModelSelectionBySession[sessionId] : null
  const sessionEffortRaw = sessionId ? reasoningBySession[sessionId] : undefined

  const currentEffort: string | null =
    sessionEffortRaw !== undefined
      ? sessionEffortRaw || null
      : sessionSelection &&
          sessionSelection.next_turn_backend_id === activeBackendId &&
          sessionSelection.next_turn_model_id === activeModel
        ? (sessionSelection.next_turn_effort ?? null)
        : defaultBotRoute.backendId === activeBackendId && defaultBotRoute.modelId === activeModel
          ? defaultBotRoute.effort
          : null

  return (
    <RouteTargetCascader
      variant="capsule"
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
      popoverDataSlot="backend-popover"
      triggerDataAttrs={{ 'data-backend-capsule': '' }}
      onChange={({ backendId, modelId, effort, policy }) => {
        if (!sessionId || isArchived) return
        setReasoningEffort(sessionId, effort ?? '')
        onSelect(backendId, modelId, policy ?? 'next_turn_only', effort)
      }}
    />
  )
}
