// Bot Detail Tab 2: Ordered Multi-Engine Fallback Chain (D47-4 shared RouteTargetCascader on every step
// and Add Step bar, drag grip, Alt+Up/Down keyboard reorder + aria-live, D37 neutral pills).
import { useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { Bot, FallbackSlot } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { setBotReasoningPref } from '@/lib/botReasoningPrefs'
import { normalizeReasoningEffort, resolveVendorReasoning } from '@/lib/vendorReasoning'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'

export function BotEngineChainTab({ bot }: { bot: Bot }) {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const saveFallbackChain = useAppStore((s) => s.saveFallbackChain)

  const slotListRef = useRef<HTMLOListElement>(null)
  const pointerDragRef = useRef<{
    pointerId: number
    fromIdx: number
    startY: number
    active: boolean
    targetIdx: number
  } | null>(null)

  const defaultBackend = backends[0]
  const defaultModelId = defaultBackend?.available_models[0] ?? 'default'
  const defaultSpec = resolveVendorReasoning(
    defaultBackend?.model_descriptors?.find((m) => m.id === defaultModelId) ?? { id: defaultModelId },
    defaultBackend?.backend_id,
    defaultBackend?.brand_key,
  )

  const [fallbackAnnouncement, setFallbackAnnouncement] = useState('')
  const [dragIdx, setDragIdx] = useState<number | null>(null)
  const [dropIndicatorIdx, setDropIndicatorIdx] = useState<number | null>(null)
  const [newSlotBackendId, setNewSlotBackendId] = useState(defaultBackend?.backend_id ?? 'claude-code')
  const [newSlotModelId, setNewSlotModelId] = useState(defaultModelId)
  const [newSlotEffort, setNewSlotEffort] = useState<string | null>(defaultSpec.defaultValue)

  const currentChain = useMemo(
    () => fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id) ?? null,
    [bot.fallback_chain_id, fallbackChains],
  )

  const selectedNewSlotBackend = useMemo(
    () => backends.find((b) => b.backend_id === newSlotBackendId) ?? backends[0] ?? null,
    [backends, newSlotBackendId],
  )
  const newSlotModels = useMemo(
    () =>
      selectedNewSlotBackend && selectedNewSlotBackend.available_models.length > 0
        ? selectedNewSlotBackend.available_models
        : ['default'],
    [selectedNewSlotBackend],
  )

  const effectiveBackendId = selectedNewSlotBackend?.backend_id ?? newSlotBackendId
  const effectiveModelId = newSlotModels.includes(newSlotModelId) ? newSlotModelId : newSlotModels[0]
  const effectiveNewSpec = useMemo(() => {
    const desc =
      selectedNewSlotBackend?.model_descriptors?.find((m) => m.id === effectiveModelId) ?? {
        id: effectiveModelId,
      }
    return resolveVendorReasoning(desc, effectiveBackendId, selectedNewSlotBackend?.brand_key)
  }, [selectedNewSlotBackend, effectiveModelId, effectiveBackendId])
  const effectiveEffort = effectiveNewSpec.supported
    ? normalizeReasoningEffort(effectiveNewSpec, newSlotEffort)
    : null

  const backendDisplayName = (backendId: string) =>
    backends.find((b) => b.backend_id === backendId)?.display_name ?? backendId

  const computePointerDropTarget = (clientY: number, fallbackIdx: number): number => {
    const items = slotListRef.current?.querySelectorAll<HTMLElement>('[data-fallback-slot]')
    if (!items || items.length === 0) return fallbackIdx
    const rects = [...items].map((el) => el.getBoundingClientRect())
    for (let i = 0; i < rects.length; i += 1) {
      const r = rects[i]
      if (clientY >= r.top && clientY <= r.bottom) return i
      if (clientY < r.top) return i
    }
    return rects.length - 1
  }

  const reorderSlot = async (fromIdx: number, toIdx: number) => {
    if (!currentChain) return
    if (toIdx < 0 || toIdx >= currentChain.slots.length || fromIdx === toIdx) return
    const next = [...currentChain.slots]
    const [moved] = next.splice(fromIdx, 1)
    next.splice(toIdx, 0, moved)
    const label = `${backendDisplayName(moved.backend_id)} (${moved.model_id})`
    setFallbackAnnouncement(
      t('bots.fallbackReordered', { name: label, pos: toIdx + 1, total: next.length }),
    )
    const prevUpdatedAt = currentChain.updated_at_ms
    try {
      await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, next)
      const saved = useAppStore.getState().fallbackChains.find((c) => c.chain_id === currentChain.chain_id)
      if (saved && saved.updated_at_ms !== prevUpdatedAt && saved.slots[0]) {
        setBotReasoningPref(bot.bot_id, {
          backendId: saved.slots[0].backend_id,
          modelId: saved.slots[0].model_id,
          effort: saved.slots[0].effort ?? null,
        })
      }
    } catch {
      // saveFallbackChain surfaces protocol error toast
    }
  }

  const updateSlotRoute = async (
    idx: number,
    selection: { backendId: string; modelId: string; effort: string | null },
  ) => {
    if (!currentChain) return
    const next: FallbackSlot[] = currentChain.slots.map((s, i) =>
      i === idx
        ? {
            ...s,
            backend_id: selection.backendId,
            model_id: selection.modelId,
            effort: selection.effort,
          }
        : s,
    )
    const prevUpdatedAt = currentChain.updated_at_ms
    try {
      await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, next)
      const saved = useAppStore.getState().fallbackChains.find((c) => c.chain_id === currentChain.chain_id)
      if (
        idx === 0 &&
        saved &&
        saved.updated_at_ms !== prevUpdatedAt &&
        saved.slots[0]?.backend_id === selection.backendId &&
        saved.slots[0]?.model_id === selection.modelId
      ) {
        setBotReasoningPref(bot.bot_id, selection)
      }
    } catch {
      // saveFallbackChain surfaces protocol error toast
    }
  }

  const toggleSlotEnabled = async (idx: number) => {
    if (!currentChain) return
    const next: FallbackSlot[] = currentChain.slots.map((s, i) =>
      i === idx
        ? { ...s, health: s.health.kind === 'disabled' ? { kind: 'ready' } : { kind: 'disabled' } }
        : s,
    )
    await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, next)
  }

  const removeSlot = async (idx: number) => {
    if (!currentChain || currentChain.slots.length <= 1) return
    const next = currentChain.slots.filter((_, i) => i !== idx)
    await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, next)
  }

  const addSlot = async () => {
    if (!currentChain) return
    const targetBackend = selectedNewSlotBackend ?? backends[0]
    if (!targetBackend) return
    const chosenModel = effectiveModelId || targetBackend.available_models[0] || 'default'
    const next: FallbackSlot[] = [
      ...currentChain.slots,
      {
        backend_id: targetBackend.backend_id,
        model_id: chosenModel,
        effort: effectiveEffort,
        permission_profile: 'standard_workspace',
        health: { kind: 'ready' },
      },
    ]
    await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, next)
  }

  return (
    <Card data-bot-card="fallback">
      <CardHeader>
        <CardTitle>{t('bots.cardFallbackTitle')}</CardTitle>
        <p className="text-[12px] text-ink-3">{t('bots.fallbackHint')}</p>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <div role="status" aria-live="polite" data-fallback-live className="sr-only">
          {fallbackAnnouncement}
        </div>

        {currentChain && (
          <ol ref={slotListRef} className="flex flex-col gap-1.5" data-fallback-list>
            {currentChain.slots.map((slot, idx) => {
              const total = currentChain.slots.length
              const engineLabel = backendDisplayName(slot.backend_id)
              const isDropTarget = dropIndicatorIdx === idx && dragIdx !== null && dragIdx !== idx
              const healthDot =
                slot.health.kind === 'ready'
                  ? 'on'
                  : slot.health.kind === 'cooling_down'
                    ? 'warn'
                    : slot.health.kind === 'auth_expired'
                      ? 'err'
                      : 'off'
              const healthText =
                slot.health.kind === 'ready'
                  ? t('bots.slotReady')
                  : slot.health.kind === 'cooling_down'
                    ? t('bots.slotCoolingDown')
                    : slot.health.kind === 'auth_expired'
                      ? t('bots.slotAuthExpired')
                      : t('bots.slotDisabled')

              return (
                <li
                  key={`${slot.backend_id}-${slot.model_id}-${idx}`}
                  tabIndex={0}
                  data-fallback-slot={idx}
                  data-slot-backend={slot.backend_id}
                  data-dragging={dragIdx === idx ? 'true' : undefined}
                  onPointerDown={(e) => {
                    if (e.button !== 0) return
                    const targetEl = e.target as HTMLElement | null
                    if (targetEl?.closest('button, input, select, textarea, a')) return
                    pointerDragRef.current = {
                      pointerId: e.pointerId,
                      fromIdx: idx,
                      startY: e.clientY,
                      active: false,
                      targetIdx: idx,
                    }
                    try {
                      e.currentTarget.setPointerCapture?.(e.pointerId)
                    } catch {
                      // ignore in synthetic environments
                    }
                  }}
                  onPointerMove={(e) => {
                    const drag = pointerDragRef.current
                    if (!drag || drag.pointerId !== e.pointerId) return
                    const target = computePointerDropTarget(e.clientY, drag.fromIdx)
                    if (!drag.active && (Math.abs(e.clientY - drag.startY) >= 4 || target !== drag.fromIdx)) {
                      drag.active = true
                    }
                    if (drag.active) {
                      drag.targetIdx = target
                      setDragIdx(drag.fromIdx)
                      setDropIndicatorIdx(target !== drag.fromIdx ? target : null)
                    }
                  }}
                  onPointerUp={(e) => {
                    const drag = pointerDragRef.current
                    if (!drag || drag.pointerId !== e.pointerId) return
                    try {
                      e.currentTarget.releasePointerCapture?.(e.pointerId)
                    } catch {
                      // ignore
                    }
                    const finalTarget = drag.active
                      ? computePointerDropTarget(e.clientY, drag.targetIdx)
                      : drag.fromIdx
                    pointerDragRef.current = null
                    setDragIdx(null)
                    setDropIndicatorIdx(null)
                    if (drag.active && finalTarget !== drag.fromIdx) {
                      void reorderSlot(drag.fromIdx, finalTarget)
                    }
                  }}
                  onPointerCancel={(e) => {
                    const drag = pointerDragRef.current
                    if (!drag || drag.pointerId !== e.pointerId) return
                    try {
                      e.currentTarget.releasePointerCapture?.(e.pointerId)
                    } catch {
                      // ignore
                    }
                    pointerDragRef.current = null
                    setDragIdx(null)
                    setDropIndicatorIdx(null)
                  }}
                  onKeyDown={(e) => {
                    if (e.altKey && e.key === 'ArrowUp') {
                      e.preventDefault()
                      void reorderSlot(idx, idx - 1)
                    } else if (e.altKey && e.key === 'ArrowDown') {
                      e.preventDefault()
                      void reorderSlot(idx, idx + 1)
                    }
                  }}
                  className={[
                    'hx-focus relative flex touch-none select-none flex-wrap items-center gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12.5px] shadow-[inset_0_0_0_1px_var(--line-soft)] transition-opacity',
                    dragIdx === idx ? 'opacity-60' : '',
                  ].join(' ')}
                >
                  {isDropTarget && (
                    <div
                      data-drop-indicator={idx}
                      aria-hidden
                      className={[
                        'pointer-events-none absolute right-2 left-2 h-0.5 rounded-full bg-[var(--accent)]',
                        dragIdx !== null && idx > dragIdx ? '-bottom-1' : '-top-1',
                      ].join(' ')}
                    />
                  )}
                  <span
                    data-drag-handle
                    aria-hidden
                    className="inline-flex cursor-grab items-center text-ink-3 active:cursor-grabbing"
                  >
                    <Icon name="grip" size={14} />
                  </span>
                  <span className="w-5 font-mono text-[11.5px] font-medium text-ink-3 tabular-nums">
                    #{idx + 1}
                  </span>
                  <span className="sr-only" data-slot-engine-name>
                    {engineLabel}
                  </span>
                  <div className="min-w-[220px] flex-1">
                    <RouteTargetCascader
                      variant="field"
                      backends={backends}
                      backendId={slot.backend_id}
                      modelId={slot.model_id}
                      effort={slot.effort ?? null}
                      ariaLabel={`${t('bots.fallbackSelectEngine')} #${idx + 1}`}
                      triggerDataAttrs={{ 'data-fallback-slot-cascader': String(idx) }}
                      onChange={(next) => void updateSlotRoute(idx, next)}
                    />
                  </div>
                  <Badge variant="neutral">
                    <Dot tone={healthDot} />
                    {healthText}
                  </Badge>
                  <div className="ml-auto flex items-center gap-1">
                    <IconButton
                      label={t('bots.fallbackMoveUp')}
                      size="sm"
                      disabled={idx === 0}
                      onClick={() => void reorderSlot(idx, idx - 1)}
                    >
                      <Icon name="arrow-up" size={13} />
                    </IconButton>
                    <IconButton
                      label={t('bots.fallbackMoveDown')}
                      size="sm"
                      disabled={idx === total - 1}
                      onClick={() => void reorderSlot(idx, idx + 1)}
                    >
                      <Icon name="arrow-down" size={13} />
                    </IconButton>
                    <Button size="xs" variant="ghost" onClick={() => void toggleSlotEnabled(idx)}>
                      {slot.health.kind === 'disabled' ? t('bots.fallbackEnable') : t('bots.fallbackDisable')}
                    </Button>
                    <IconButton
                      label={t('bots.fallbackRemoveSlot')}
                      size="sm"
                      disabled={total <= 1}
                      onClick={() => void removeSlot(idx)}
                    >
                      <Icon name="close" size={13} />
                    </IconButton>
                  </div>
                </li>
              )
            })}
          </ol>
        )}

        <div className="flex flex-wrap items-center gap-2 pt-1">
          <div className="min-w-[260px] flex-1">
            <RouteTargetCascader
              variant="field"
              backends={backends}
              backendId={effectiveBackendId}
              modelId={effectiveModelId}
              effort={effectiveEffort}
              ariaLabel={t('bots.fallbackSelectEngine')}
              triggerDataAttrs={{ 'data-fallback-new-slot-cascader': '' }}
              onChange={({ backendId, modelId, effort }) => {
                setNewSlotBackendId(backendId)
                setNewSlotModelId(modelId)
                setNewSlotEffort(effort)
              }}
            />
          </div>
          <Button size="sm" data-fallback-add-slot-btn onClick={() => void addSlot()}>
            <Icon name="plus" size={13} />
            {t('bots.fallbackAddSlot')}
          </Button>
        </div>
      </CardContent>
    </Card>
  )
}
