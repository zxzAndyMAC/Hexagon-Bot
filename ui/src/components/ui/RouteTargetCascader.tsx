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
  isBackendReady,
  isDemoBackend,
  normalizeBackendModels,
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

  const cliAgents = useMemo(() => readyBackends.filter((b) => b.kind === 'cli' || b.kind === 'acp'), [readyBackends])
  const directAgents = useMemo(() => readyBackends.filter((b) => b.kind === 'direct_llm'), [readyBackends])
  const orderedAgents = useMemo(() => {
    const primary = [...cliAgents, ...directAgents, ...demoBackends]
    return primary.length > 0 ? primary : backends
  }, [cliAgents, directAgents, demoBackends, backends])

  const activeBackend = useMemo(
    () => backends.find((b) => b.backend_id === backendId) ?? orderedAgents[0] ?? null,
    [backends, backendId, orderedAgents],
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

  const [previewAgentId, setPreviewAgentId] = useState<string>(activeBackend?.backend_id ?? backendId)
  const [previewModelId, setPreviewModelId] = useState<string>(activeModelDesc.id)
  const [focusCol, setFocusCol] = useState<0 | 1 | 2>(1)
  const [focusedEffortIdx, setFocusedEffortIdx] = useState(0)
  const [portalStyle, setPortalStyle] = useState<CSSProperties | null>(null)
  const [prevOpen, setPrevOpen] = useState(open)
  const [prevPreviewKey, setPrevPreviewKey] = useState('')

  if (open !== prevOpen) {
    setPrevOpen(open)
    if (open) {
      setPreviewAgentId(activeBackend?.backend_id ?? orderedAgents[0]?.backend_id ?? '')
      setPreviewModelId(activeModelDesc.id)
      setFocusCol(1)
    }
  }

  const previewAgent = useMemo(
    () => orderedAgents.find((b) => b.backend_id === previewAgentId) ?? orderedAgents[0] ?? null,
    [orderedAgents, previewAgentId],
  )
  const previewModels = useMemo(() => (previewAgent ? normalizeBackendModels(previewAgent) : []), [previewAgent])
  const previewModel = useMemo(
    () => previewModels.find((m) => m.id === previewModelId) ?? previewModels[0] ?? null,
    [previewModels, previewModelId],
  )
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

  const previewKey = open && previewAgent && previewModel ? `${previewAgent.backend_id}:${previewModel.id}:${effectiveStrictEffort ?? ''}` : ''
  if (previewKey !== prevPreviewKey) {
    setPrevPreviewKey(previewKey)
    if (open && previewAgent && previewModel) {
      const resolved = resolveEffortFor(previewAgent, previewModel)
      const idx = resolved ? previewSpec.tiers.findIndex((tier) => tier.value === resolved) : 0
      setFocusedEffortIdx(idx >= 0 ? idx : 0)
    }
  }

  const selectPreviewAgent = useCallback(
    (agent: AgentBackendStatus) => {
      setPreviewAgentId(agent.backend_id)
      const models = normalizeBackendModels(agent)
      if (agent.backend_id === backendId && models.some((m) => m.id === modelId)) {
        setPreviewModelId(modelId)
      } else if (models[0]) {
        setPreviewModelId(models[0].id)
      }
    },
    [backendId, modelId],
  )

  const commitSelection = useCallback(
    (agent: AgentBackendStatus, mod: ModelDescriptor, chosenEffort: string | null, policy?: MidTurnSwitchPolicy) => {
      const spec = resolveVendorReasoning(mod, agent.backend_id, agent.brand_key, {
        strictAuthoritative: strictAppliedEffort,
      })
      const finalEffort = !spec.supported
        ? null
        : strictAppliedEffort && chosenEffort == null
          ? null
          : normalizeReasoningEffort(spec, chosenEffort)
      onChange({ backendId: agent.backend_id, modelId: mod.id, effort: finalEffort, ...(policy ? { policy } : {}) })
      setOpen(false, true)
    },
    [onChange, setOpen, strictAppliedEffort],
  )

  useLayoutEffect(() => {
    if (!open) return
    setPortalStyle(computeCascaderPortalStyle(triggerRef.current, 600, 360, align))
  }, [open, align])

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
        if (focusCol === 0 && orderedAgents.length > 0) {
          const cur = Math.max(0, orderedAgents.findIndex((a) => a.backend_id === previewAgent?.backend_id))
          selectPreviewAgent(orderedAgents[(cur + delta + orderedAgents.length) % orderedAgents.length])
        } else if (focusCol === 1 && previewModels.length > 0) {
          const cur = Math.max(0, previewModels.findIndex((m) => m.id === previewModel?.id))
          setPreviewModelId(previewModels[(cur + delta + previewModels.length) % previewModels.length].id)
        } else if (focusCol === 2 && previewSpec.tiers.length > 0) {
          setFocusedEffortIdx((cur) => (cur + delta + previewSpec.tiers.length) % previewSpec.tiers.length)
        }
        return
      }
      if (e.key === 'Enter' && previewAgent) {
        e.preventDefault()
        e.stopPropagation()
        if (focusCol === 0) {
          setFocusCol(1)
          return
        }
        if (!previewModel) return
        const pol = liveTurnActive ? 'next_turn_only' : undefined
        if (focusCol === 1) {
          commitSelection(previewAgent, previewModel, resolveEffortFor(previewAgent, previewModel), pol)
        } else if (focusCol === 2 && previewSpec.supported && previewSpec.tiers[focusedEffortIdx]) {
          commitSelection(previewAgent, previewModel, previewSpec.tiers[focusedEffortIdx].value, pol)
        }
      }
    }
    const onScrollOrResize = (e: Event) => {
      if (e.type === 'scroll' && portalRef.current?.contains(e.target as Node)) return
      setPortalStyle(computeCascaderPortalStyle(triggerRef.current, 600, 360, align))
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
    focusCol,
    focusedEffortIdx,
    liveTurnActive,
    orderedAgents,
    previewAgent,
    previewModel,
    previewModels,
    previewSpec.supported,
    previewSpec.tiers,
    commitSelection,
    resolveEffortFor,
    selectPreviewAgent,
    setOpen,
  ])

  useEffect(() => {
    if (open) portalRef.current?.focus({ preventScroll: true })
  }, [open])

  const isPreviewCurrentModel = previewAgent?.backend_id === backendId && previewModel?.id === modelId
  const previewActiveEffort = previewAgent && previewModel ? resolveEffortFor(previewAgent, previewModel) : null
  const activeDescendantId =
    focusCol === 0 && previewAgent
      ? `${baseId}-ag-${previewAgent.backend_id}`
      : focusCol === 1 && previewAgent && previewModel
        ? `${baseId}-mod-${previewAgent.backend_id}-${previewModel.id}`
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
                'hx-focus inline-flex h-[26px] max-w-[244px] cursor-pointer items-center gap-1.5 rounded-full px-2 text-[11.5px] transition-colors disabled:cursor-default disabled:opacity-50',
                open ? 'bg-hover-2 text-ink ring-1 ring-line-strong' : 'bg-canvas/75 text-ink-2 hover:bg-hover-2 hover:text-ink',
              ].join(' ')
            : [
                'hx-focus inline-flex h-8 w-full min-w-0 cursor-pointer items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 text-left text-[12px] text-ink ring-1 ring-line-soft transition-colors hover:bg-hover disabled:cursor-default disabled:opacity-50',
                open ? 'ring-line-strong' : '',
              ].join(' '),
          className ?? '',
        ].join(' ')}
      >
        <span className="flex min-w-0 items-center gap-1.5">
          <ProviderIcon iconKey={iconKeyForBackendStatus(activeBackend)} size={14} />
          {variant === 'field' && (
            <>
              <span className="max-w-[120px] shrink-0 truncate font-medium text-ink" data-cascader-trigger-agent>
                {agentDisplayName}
              </span>
              <span className="text-ink-3" aria-hidden="true">·</span>
            </>
          )}
          <span className="min-w-0 truncate font-medium text-ink" data-cascader-trigger-model>{modelLabel}</span>
          {activeReasoningSpec.supported && activeEffortLabel && (
            <span className="shrink-0 text-[11px] text-ink-3" data-cascader-trigger-effort>· {activeEffortLabel}</span>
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
            <div className="grid shrink-0 grid-cols-[minmax(150px,1.05fr)_minmax(180px,1.2fr)_minmax(150px,1fr)] border-b border-line-soft bg-page/70 text-[10.5px] font-semibold tracking-[0.02em] text-ink-3">
              <div className="truncate border-r border-line-soft px-3 py-1.5" title={t('cascader.colAgents')}>{t('cascader.colAgents')}</div>
              <div className="truncate border-r border-line-soft px-3 py-1.5" title={t('cascader.colModels')}>{t('cascader.colModels')}</div>
              <div className="truncate px-3 py-1.5" title={t(previewSpec.labelKey)}>{t(previewSpec.labelKey)}</div>
            </div>
            <RouteCascaderColumns
              baseId={baseId}
              cliAgents={cliAgents}
              directAgents={directAgents}
              unavailableBackends={unavailableBackends}
              demoBackends={demoBackends}
              backendId={backendId}
              modelId={modelId}
              previewAgent={previewAgent}
              previewModels={previewModels}
              previewModel={previewModel}
              previewSpec={previewSpec}
              isPreviewCurrentModel={isPreviewCurrentModel}
              previewActiveEffort={previewActiveEffort}
              focusCol={focusCol}
              focusedEffortIdx={focusedEffortIdx}
              liveTurnActive={liveTurnActive}
              strictAppliedEffort={strictAppliedEffort}
              onSelectPreviewAgent={selectPreviewAgent}
              onSelectPreviewModel={setPreviewModelId}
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
