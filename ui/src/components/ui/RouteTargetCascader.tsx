// D47-3 / D47-4 Shared 3-Column Cascading Route Selector (Agent/Provider -> Model -> Vendor-Native Reasoning Effort).
// Portal-mounted with viewport clamping, pointer-events-auto for Radix Dialog compatibility,
// full Arrow/Enter/Escape keyboard navigation, D37 neutral grayscale, and honest unsupported state.
import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { ChevronDown } from 'lucide-react'
import type { AgentBackendStatus, MidTurnSwitchPolicy, ModelDescriptor } from '@hexagon/protocol-ts'
import { iconKeyForBackendStatus } from '@/providerIcons'
import {
  formatEffortCapsuleLabel,
  normalizeReasoningEffort,
  resolveAuthoritativeDefaultEffort,
  resolveVendorReasoning,
} from '@/lib/vendorReasoning'
import { ProviderIcon } from '@/components/ProviderIcon'
import {
  computeCascaderPortalStyle,
  getGroupModelsWithFallback,
  groupCascaderAgents,
  isBackendReady,
  isDemoBackend,
  normalizeBackendModels,
  resolveQuickSwitchModelItem,
  writeLastUsedModelForEngine,
  type CascaderAgentGroup,
  type CascaderModelItem,
} from './routeCascaderHelpers'
import { RouteCascaderColumns } from './RouteCascaderColumns'

export interface RouteTargetSelection {
  backendId: string
  modelId: string
  effort: string | null
  policy?: MidTurnSwitchPolicy
}

export interface RouteTargetCascaderProps {
  backends: AgentBackendStatus[]
  backendId: string
  modelId: string
  effort: string | null
  onChange: (selection: RouteTargetSelection) => void
  variant?: 'capsule' | 'field'
  strictAppliedEffort?: boolean
  disabled?: boolean
  liveTurnActive?: boolean
  open?: boolean
  onOpenChange?: (open: boolean) => void
  onCloseAutoFocus?: (e: Event) => void
  onOpenSettingsProviders?: () => void
  onOpenEngines?: () => void
  ariaLabel?: string
  triggerDataAttrs?: Record<string, string | boolean | undefined>
  popoverDataSlot?: string
  align?: 'start' | 'end'
  className?: string
}

export function RouteTargetCascader({
  backends,
  backendId,
  modelId,
  effort,
  onChange,
  variant = 'field',
  strictAppliedEffort = false,
  disabled = false,
  liveTurnActive = false,
  open: controlledOpen,
  onOpenChange,
  onCloseAutoFocus,
  onOpenSettingsProviders,
  onOpenEngines,
  ariaLabel,
  triggerDataAttrs,
  popoverDataSlot = 'route-target-cascader-popover',
  align = 'start',
  className,
}: RouteTargetCascaderProps) {
  const { t } = useTranslation()
  const baseId = useId()
  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const portalRef = useRef<HTMLDivElement | null>(null)

  const [uncontrolledOpen, setUncontrolledOpen] = useState(false)
  const isControlled = controlledOpen !== undefined
  const open = isControlled ? controlledOpen : uncontrolledOpen

  const setOpen = useCallback(
    (next: boolean, restoreFocus = false) => {
      if (!isControlled) setUncontrolledOpen(next)
      onOpenChange?.(next)
      if (!next && restoreFocus) {
        const synthetic = new Event('cascader-close-auto-focus', { cancelable: true })
        onCloseAutoFocus?.(synthetic)
        if (!synthetic.defaultPrevented) {
          triggerRef.current?.focus()
        }
      }
    },
    [isControlled, onOpenChange, onCloseAutoFocus],
  )

  const demoBackends = useMemo(() => backends.filter(isDemoBackend), [backends])
  const realBackends = useMemo(() => backends.filter((b) => !isDemoBackend(b)), [backends])
  const readyBackends = useMemo(() => realBackends.filter(isBackendReady), [realBackends])
  const unavailableBackends = useMemo(() => {
    const readyIds = new Set(readyBackends.map((b) => b.backend_id))
    return realBackends.filter((b) => !readyIds.has(b.backend_id))
  }, [realBackends, readyBackends])

  const cliGroups = useMemo(
    () => groupCascaderAgents(readyBackends.filter((b) => b.kind === 'cli' || b.kind === 'acp')),
    [readyBackends],
  )
  const directGroups = useMemo(
    () => groupCascaderAgents(readyBackends.filter((b) => b.kind === 'direct_llm')),
    [readyBackends],
  )
  const unavailableGroups = useMemo(
    () => groupCascaderAgents(unavailableBackends),
    [unavailableBackends],
  )
  const demoGroups = useMemo(() => groupCascaderAgents(demoBackends), [demoBackends])
  const quickSwitchGroups = useMemo(() => [...cliGroups, ...directGroups], [cliGroups, directGroups])
  const showQuickSwitch = quickSwitchGroups.length >= 2 && !liveTurnActive
  const popoverHeight = showQuickSwitch ? 396 : 360
  const orderedGroups = useMemo(() => {
    const primary = [...cliGroups, ...directGroups, ...demoGroups]
    return primary.length > 0 ? primary : unavailableGroups
  }, [cliGroups, directGroups, demoGroups, unavailableGroups])

  const activeBackend = useMemo(
    () => backends.find((b) => b.backend_id === backendId) ?? orderedGroups[0]?.primaryBackend ?? null,
    [backends, backendId, orderedGroups],
  )
  const activeGroup = useMemo(
    () =>
      orderedGroups.find((g) => g.backends.some((b) => b.backend_id === backendId)) ??
      orderedGroups[0] ??
      null,
    [orderedGroups, backendId],
  )
  const activeModels = useMemo(() => (activeBackend ? normalizeBackendModels(activeBackend) : []), [activeBackend])
  const activeModelDesc: ModelDescriptor = useMemo(
    () =>
      activeModels.find((m) => m.id === modelId) ??
      (modelId && modelId !== 'default'
        ? { id: modelId }
        : (activeModels[0] ?? { id: 'default' })),
    [activeModels, modelId],
  )
  const activeReasoningSpec = useMemo(
    () =>
      resolveVendorReasoning(activeModelDesc, activeBackend?.backend_id ?? backendId, activeBackend?.brand_key, {
        strictAuthoritative: strictAppliedEffort,
      }),
    [activeModelDesc, activeBackend, backendId, strictAppliedEffort],
  )
  const effectiveStrictEffort = useMemo(() => {
    if (effort) return effort
    if (!strictAppliedEffort) return null
    return resolveAuthoritativeDefaultEffort(activeModelDesc)
  }, [effort, strictAppliedEffort, activeModelDesc])
  const activeEffortLabel = useMemo(
    () => formatEffortCapsuleLabel(activeReasoningSpec, effectiveStrictEffort, !strictAppliedEffort),
    [activeReasoningSpec, effectiveStrictEffort, strictAppliedEffort],
  )

  const [previewGroupKey, setPreviewGroupKey] = useState<string>(activeGroup?.groupKey ?? '')
  const [previewItemKey, setPreviewItemKey] = useState<string>(
    activeBackend ? `${activeBackend.backend_id}:${activeModelDesc.id}` : '',
  )
  const [focusCol, setFocusCol] = useState<0 | 1 | 2>(1)
  const [focusedEffortIdx, setFocusedEffortIdx] = useState(0)
  const [portalStyle, setPortalStyle] = useState<CSSProperties | null>(null)
  const [prevOpen, setPrevOpen] = useState(open)
  const [prevPreviewKey, setPrevPreviewKey] = useState('')

  if (open !== prevOpen) {
    setPrevOpen(open)
    if (open) {
      const initialGroup = activeGroup ?? orderedGroups[0] ?? null
      const initialItems = getGroupModelsWithFallback(initialGroup, backendId, modelId)
      const initialItem =
        initialItems.find((it) => it.backend.backend_id === backendId && it.model.id === modelId) ??
        initialItems[0] ??
        null
      setPreviewGroupKey(initialGroup?.groupKey ?? '')
      setPreviewItemKey(initialItem?.key ?? '')
      setFocusCol(1)
    }
  }

  const previewGroup = useMemo(
    () => orderedGroups.find((g) => g.groupKey === previewGroupKey) ?? orderedGroups[0] ?? null,
    [orderedGroups, previewGroupKey],
  )
  const previewItems = useMemo(
    () => getGroupModelsWithFallback(previewGroup, backendId, modelId),
    [previewGroup, backendId, modelId],
  )
  const previewItem = useMemo(
    () => previewItems.find((it) => it.key === previewItemKey) ?? previewItems[0] ?? null,
    [previewItems, previewItemKey],
  )
  const previewAgent = previewItem?.backend ?? previewGroup?.primaryBackend ?? null
  const previewModel = previewItem?.model ?? null
  const previewSpec = useMemo(
    () =>
      resolveVendorReasoning(previewModel, previewAgent?.backend_id, previewAgent?.brand_key, {
        strictAuthoritative: strictAppliedEffort,
      }),
    [previewModel, previewAgent, strictAppliedEffort],
  )

  const resolveEffortFor = useCallback(
    (agent: AgentBackendStatus, mod: ModelDescriptor): string | null => {
      const spec = resolveVendorReasoning(mod, agent.backend_id, agent.brand_key, {
        strictAuthoritative: strictAppliedEffort,
      })
      if (!spec.supported) return null
      if (strictAppliedEffort) {
        const current =
          agent.backend_id === backendId && mod.id === modelId
            ? (effort ?? resolveAuthoritativeDefaultEffort(mod))
            : resolveAuthoritativeDefaultEffort(mod)
        return current ? normalizeReasoningEffort(spec, current) : null
      }
      if (agent.backend_id === backendId && mod.id === modelId) {
        return normalizeReasoningEffort(spec, effort)
      }
      return normalizeReasoningEffort(spec, null)
    },
    [backendId, modelId, effort, strictAppliedEffort],
  )

  const previewKey =
    open && previewItem ? `${previewItem.key}:${effectiveStrictEffort ?? ''}` : ''
  if (previewKey !== prevPreviewKey) {
    setPrevPreviewKey(previewKey)
    if (open && previewItem) {
      const resolved = resolveEffortFor(previewItem.backend, previewItem.model)
      const idx = resolved ? previewSpec.tiers.findIndex((tier) => tier.value === resolved) : 0
      setFocusedEffortIdx(idx >= 0 ? idx : 0)
    }
  }

  const selectPreviewGroup = useCallback(
    (group: CascaderAgentGroup) => {
      setPreviewGroupKey(group.groupKey)
      const items = getGroupModelsWithFallback(group, backendId, modelId)
      const matching = items.find((it) => it.backend.backend_id === backendId && it.model.id === modelId)
      setPreviewItemKey((matching ?? items[0])?.key ?? '')
    },
    [backendId, modelId],
  )

  const commitSelection = useCallback(
    (item: CascaderModelItem, chosenEffort: string | null, policy?: MidTurnSwitchPolicy) => {
      const agent = item.backend
      const mod = item.model
      const spec = resolveVendorReasoning(mod, agent.backend_id, agent.brand_key, {
        strictAuthoritative: strictAppliedEffort,
      })
      const finalEffort = !spec.supported
        ? null
        : strictAppliedEffort && chosenEffort == null
          ? null
          : normalizeReasoningEffort(spec, chosenEffort)
      if (!isDemoBackend(agent)) {
        writeLastUsedModelForEngine(agent.backend_id, mod.id)
      }
      onChange({
        backendId: agent.backend_id,
        modelId: mod.id,
        effort: finalEffort,
        ...(policy ? { policy } : {}),
      })
      setOpen(false, true)
    },
    [onChange, setOpen, strictAppliedEffort],
  )

  useLayoutEffect(() => {
    if (!open) return
    setPortalStyle(computeCascaderPortalStyle(triggerRef.current, 600, popoverHeight, align))
  }, [open, align, popoverHeight])

  useEffect(() => {
    if (!open) return
    const onPointerDown = (e: Event) => {
      const target = e.target as Node | null
      if (!target || portalRef.current?.contains(target) || triggerRef.current?.contains(target)) return
      setOpen(false, false)
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        e.stopImmediatePropagation()
        setOpen(false, true)
        return
      }
      if (e.key === 'Tab') {
        setOpen(false, false)
        return
      }
      if (e.key === 'ArrowRight') {
        e.preventDefault()
        e.stopPropagation()
        setFocusCol((col) => (col === 0 ? 1 : col === 1 && previewSpec.supported && previewSpec.tiers.length > 0 ? 2 : col))
        return
      }
      if (e.key === 'ArrowLeft') {
        e.preventDefault()
        e.stopPropagation()
        setFocusCol((col) => (col === 2 ? 1 : 0))
        return
      }
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault()
        e.stopPropagation()
        const delta = e.key === 'ArrowDown' ? 1 : -1
        if (focusCol === 0 && orderedGroups.length > 0) {
          const cur = Math.max(0, orderedGroups.findIndex((g) => g.groupKey === previewGroup?.groupKey))
          selectPreviewGroup(orderedGroups[(cur + delta + orderedGroups.length) % orderedGroups.length])
        } else if (focusCol === 1 && previewItems.length > 0) {
          const cur = Math.max(0, previewItems.findIndex((it) => it.key === previewItem?.key))
          setPreviewItemKey(previewItems[(cur + delta + previewItems.length) % previewItems.length].key)
        } else if (focusCol === 2 && previewSpec.tiers.length > 0) {
          setFocusedEffortIdx((cur) => (cur + delta + previewSpec.tiers.length) % previewSpec.tiers.length)
        }
        return
      }
      if (e.key === 'Enter' && previewGroup) {
        e.preventDefault()
        e.stopPropagation()
        if (focusCol === 0) {
          setFocusCol(1)
          return
        }
        if (!previewItem) return
        const pol = liveTurnActive ? 'next_turn_only' : undefined
        if (focusCol === 1) {
          commitSelection(previewItem, resolveEffortFor(previewItem.backend, previewItem.model), pol)
        } else if (focusCol === 2 && previewSpec.supported && previewSpec.tiers[focusedEffortIdx]) {
          commitSelection(previewItem, previewSpec.tiers[focusedEffortIdx].value, pol)
        }
      }
    }
    const onScrollOrResize = (e: Event) => {
      if (e.type === 'scroll' && portalRef.current?.contains(e.target as Node)) return
      setPortalStyle(computeCascaderPortalStyle(triggerRef.current, 600, popoverHeight, align))
    }
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('mousedown', onPointerDown)
    window.addEventListener('keydown', onKeyDown, true)
    window.addEventListener('resize', onScrollOrResize)
    window.addEventListener('scroll', onScrollOrResize, true)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('mousedown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown, true)
      window.removeEventListener('resize', onScrollOrResize)
      window.removeEventListener('scroll', onScrollOrResize, true)
    }
  }, [
    open,
    align,
    popoverHeight,
    focusCol,
    focusedEffortIdx,
    liveTurnActive,
    orderedGroups,
    previewGroup,
    previewItem,
    previewItems,
    previewSpec.supported,
    previewSpec.tiers,
    commitSelection,
    resolveEffortFor,
    selectPreviewGroup,
    setOpen,
  ])

  useEffect(() => {
    if (open) portalRef.current?.focus({ preventScroll: true })
  }, [open])

  const isPreviewCurrentModel =
    previewItem?.backend.backend_id === backendId && previewItem?.model.id === modelId
  const previewActiveEffort = previewItem
    ? resolveEffortFor(previewItem.backend, previewItem.model)
    : null
  const previewGroupAgentId = previewGroup
    ? (previewGroup.backends.find((b) => b.backend_id === backendId)?.backend_id ??
        previewGroup.primaryBackend.backend_id)
    : null
  const activeDescendantId =
    focusCol === 0 && previewGroupAgentId
      ? `${baseId}-ag-${previewGroupAgentId}`
      : focusCol === 1 && previewItem
        ? `${baseId}-mod-${previewItem.backend.backend_id}-${previewItem.model.id}`
        : focusCol === 2 && previewSpec.tiers[focusedEffortIdx]
          ? `${baseId}-eff-${previewSpec.tiers[focusedEffortIdx].value}`
          : undefined

  const modelLabel = activeModelDesc.display_name || activeModelDesc.id || modelId || 'default'
  const agentDisplayName = activeBackend?.display_name ?? t('chat.backendCapsule')
  const triggerTitle = activeEffortLabel ? `${agentDisplayName} · ${modelLabel} · ${activeEffortLabel}` : `${agentDisplayName} · ${modelLabel}`

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        disabled={disabled}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={ariaLabel ?? triggerTitle}
        title={triggerTitle}
        data-route-cascader-trigger
        {...triggerDataAttrs}
        onClick={() => { if (!disabled) setOpen(!open, false) }}
        className={[
          variant === 'capsule'
            ? [
                'hx-focus inline-flex h-[26px] min-w-0 max-w-[244px] shrink cursor-pointer items-center gap-1.5 rounded-full px-2 text-[11.5px] transition-colors disabled:cursor-default disabled:opacity-50',
                open ? 'bg-hover-2 text-ink ring-1 ring-line-strong' : 'bg-canvas/75 text-ink-2 hover:bg-hover-2 hover:text-ink',
              ].join(' ')
            : [
                'hx-focus inline-flex h-8 w-full min-w-0 cursor-pointer items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 text-left text-[12px] text-ink ring-1 ring-line-soft transition-colors hover:bg-hover disabled:cursor-default disabled:opacity-50',
                open ? 'ring-line-strong' : '',
              ].join(' '),
          className ?? '',
        ].join(' ')}
      >
        <span className="flex min-w-0 flex-1 items-center gap-1.5">
          <ProviderIcon iconKey={iconKeyForBackendStatus(activeBackend)} size={14} />
          {variant === 'field' && (
            <>
              <span className="max-w-[120px] shrink-0 truncate font-medium text-ink" data-cascader-trigger-agent>
                {agentDisplayName}
              </span>
              <span className="text-ink-3" aria-hidden="true">·</span>
            </>
          )}
          <span
            className={
              variant === 'capsule'
                ? 'min-w-[44px] flex-1 truncate font-medium text-ink'
                : 'min-w-0 truncate font-medium text-ink'
            }
            data-cascader-trigger-model
          >
            {modelLabel}
          </span>
          {activeReasoningSpec.supported && activeEffortLabel && (
            <span
              className={
                variant === 'capsule'
                  ? 'hidden shrink-0 text-[11px] text-ink-3 @[360px]:inline'
                  : 'shrink-0 text-[11px] text-ink-3'
              }
              data-cascader-trigger-effort
            >
              · {activeEffortLabel}
            </span>
          )}
        </span>
        <ChevronDown className="size-3 shrink-0 text-ink-3" aria-hidden="true" />
      </button>

      {open && portalStyle && typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={portalRef}
            tabIndex={-1}
            role="dialog"
            aria-label={ariaLabel ?? t('cascader.dialogAria')}
            aria-activedescendant={activeDescendantId}
            data-slot={popoverDataSlot}
            data-route-cascader-portal="true"
            style={portalStyle}
            className="pointer-events-auto hx-reveal z-[100] flex flex-col overflow-hidden rounded-[var(--r-card)] bg-surface text-ink shadow-[var(--shadow-overlay)] ring-1 ring-line outline-none"
          >
            {showQuickSwitch && (
              <div
                data-slot="cascader-quick-switch"
                aria-label={t('cascader.quickSwitchLabel')}
                className="flex h-[36px] shrink-0 items-center gap-1 overflow-x-auto border-b border-line-soft bg-page/80 px-2.5"
              >
                <span className="shrink-0 text-[10.5px] font-medium text-ink-3">
                  {t('cascader.quickSwitchLabel')}
                </span>
                {quickSwitchGroups.map((group) => {
                  const isCurrent = group.backends.some((b) => b.backend_id === backendId)
                  const quickItem = resolveQuickSwitchModelItem(group)
                  return (
                    <button
                      key={group.groupKey}
                      type="button"
                      data-cascader-quick-engine={group.primaryBackend.backend_id}
                      data-active={isCurrent ? 'true' : 'false'}
                      onMouseEnter={() => {
                        selectPreviewGroup(group)
                        if (quickItem) setPreviewItemKey(quickItem.key)
                      }}
                      onFocus={() => {
                        selectPreviewGroup(group)
                        if (quickItem) setPreviewItemKey(quickItem.key)
                      }}
                      onClick={() => {
                        if (!quickItem) return
                        commitSelection(quickItem, resolveEffortFor(quickItem.backend, quickItem.model))
                      }}
                      className={[
                        'hx-focus inline-flex h-[24px] shrink-0 cursor-pointer items-center gap-1 rounded-full px-2 text-[11px] font-medium transition-colors',
                        isCurrent
                          ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
                          : 'bg-inset text-ink-2 ring-1 ring-line-soft hover:bg-hover hover:text-ink',
                      ].join(' ')}
                    >
                      <ProviderIcon iconKey={iconKeyForBackendStatus(group.primaryBackend)} size={14} />
                      <span className="max-w-[110px] truncate">{group.primaryBackend.display_name}</span>
                    </button>
                  )
                })}
              </div>
            )}
            <div className="grid shrink-0 grid-cols-[minmax(150px,1.05fr)_minmax(180px,1.2fr)_minmax(150px,1fr)] border-b border-line-soft bg-page/70 text-[10.5px] font-semibold tracking-[0.02em] text-ink-3">
              <div className="truncate border-r border-line-soft px-3 py-1.5" title={t('cascader.colAgents')}>{t('cascader.colAgents')}</div>
              <div className="truncate border-r border-line-soft px-3 py-1.5" title={t('cascader.colModels')}>{t('cascader.colModels')}</div>
              <div className="truncate px-3 py-1.5" title={t(previewSpec.labelKey)}>{t(previewSpec.labelKey)}</div>
            </div>
            <RouteCascaderColumns
              baseId={baseId}
              cliGroups={cliGroups}
              directGroups={directGroups}
              unavailableGroups={unavailableGroups}
              demoGroups={demoGroups}
              backendId={backendId}
              modelId={modelId}
              previewGroup={previewGroup}
              previewItems={previewItems}
              previewItem={previewItem}
              previewSpec={previewSpec}
              isPreviewCurrentModel={isPreviewCurrentModel}
              previewActiveEffort={previewActiveEffort}
              focusCol={focusCol}
              focusedEffortIdx={focusedEffortIdx}
              liveTurnActive={liveTurnActive}
              strictAppliedEffort={strictAppliedEffort}
              onSelectPreviewGroup={selectPreviewGroup}
              onSelectPreviewItem={setPreviewItemKey}
              onSetFocusCol={setFocusCol}
              onSetFocusedEffortIdx={setFocusedEffortIdx}
              resolveEffortFor={resolveEffortFor}
              onCommit={commitSelection}
              onOpenSettingsProviders={onOpenSettingsProviders}
              onOpenEngines={onOpenEngines}
              onClosePopover={() => setOpen(false, false)}
            />
          </div>,
          document.body,
        )}
    </>
  )
}
