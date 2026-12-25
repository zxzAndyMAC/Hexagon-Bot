// 3-Column body for shared RouteTargetCascader (Col 1: Agents/Providers, Col 2: Models, Col 3: Vendor-Native Reasoning).
import { useEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'
import { Brain, Check, ChevronRight, Lock, Zap } from 'lucide-react'
import type { AgentBackendStatus, MidTurnSwitchPolicy, ModelDescriptor } from '@hexagon/protocol-ts'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { resolveVendorReasoning, type VendorReasoningSpec } from '@/lib/vendorReasoning'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import {
  formatContextShort,
  readinessMicroBadgeKey,
  type CascaderAgentGroup,
  type CascaderModelItem,
} from './routeCascaderHelpers'

export interface RouteCascaderColumnsProps {
  baseId: string
  cliGroups: CascaderAgentGroup[]
  directGroups: CascaderAgentGroup[]
  unavailableGroups: CascaderAgentGroup[]
  demoGroups: CascaderAgentGroup[]
  backendId: string
  modelId: string
  previewGroup: CascaderAgentGroup | null
  previewItems: CascaderModelItem[]
  previewItem: CascaderModelItem | null
  previewSpec: VendorReasoningSpec
  isPreviewCurrentModel: boolean
  previewActiveEffort: string | null
  focusCol: 0 | 1 | 2
  focusedEffortIdx: number
  liveTurnActive: boolean
  strictAppliedEffort?: boolean
  onSelectPreviewGroup: (group: CascaderAgentGroup) => void
  onSelectPreviewItem: (itemKey: string) => void
  onSetFocusCol: (col: 0 | 1 | 2) => void
  onSetFocusedEffortIdx: (idx: number) => void
  resolveEffortFor: (agent: AgentBackendStatus, mod: ModelDescriptor) => string | null
  onCommit: (item: CascaderModelItem, effort: string | null, policy?: MidTurnSwitchPolicy) => void
  onOpenSettingsProviders?: () => void
  onOpenEngines?: () => void
  onClosePopover: () => void
}

export function RouteCascaderColumns({
  baseId,
  cliGroups,
  directGroups,
  unavailableGroups,
  demoGroups,
  backendId,
  modelId,
  previewGroup,
  previewItems,
  previewItem,
  previewSpec,
  isPreviewCurrentModel,
  previewActiveEffort,
  focusCol,
  focusedEffortIdx,
  liveTurnActive,
  strictAppliedEffort = false,
  onSelectPreviewGroup,
  onSelectPreviewItem,
  onSetFocusCol,
  onSetFocusedEffortIdx,
  resolveEffortFor,
  onCommit,
  onOpenSettingsProviders,
  onOpenEngines,
  onClosePopover,
}: RouteCascaderColumnsProps) {
  const { t } = useTranslation()
  const modelsColRef = useRef<HTMLDivElement | null>(null)
  const effortColRef = useRef<HTMLDivElement | null>(null)

  const previewGroupKey = previewGroup?.groupKey ?? null
  const previewItemKey = previewItem?.key ?? null

  useEffect(() => {
    if (modelsColRef.current) modelsColRef.current.scrollTop = 0
    if (effortColRef.current) effortColRef.current.scrollTop = 0
  }, [previewGroupKey])

  useEffect(() => {
    if (effortColRef.current) effortColRef.current.scrollTop = 0
  }, [previewItemKey])

  const handleConfigureUnavailable = (ag: AgentBackendStatus) => {
    onClosePopover()
    if (
      ag.dispatch_readiness === 'needs_login' ||
      ag.dispatch_readiness === 'not_installed' ||
      ag.dispatch_readiness === 'quota_exhausted'
    ) {
      if (onOpenEngines) {
        onOpenEngines()
        return
      }
    }
    onOpenSettingsProviders?.()
  }

  const renderGroupRows = (list: CascaderAgentGroup[], isDemo = false) =>
    list.map((group) => {
      const ag = group.primaryBackend
      const isPrev = previewGroup?.groupKey === group.groupKey
      const matchedMember = group.backends.find((b) => b.backend_id === backendId)
      const isCur = Boolean(matchedMember)
      const dataAgentId = matchedMember?.backend_id ?? ag.backend_id
      const badgeKey = isDemo ? null : readinessMicroBadgeKey(ag)
      return (
        <button
          key={group.groupKey}
          id={`${baseId}-ag-${dataAgentId}`}
          type="button"
          role="option"
          aria-selected={isPrev}
          data-cascader-agent={dataAgentId}
          data-cascader-group={group.groupKey}
          data-cascader-demo={isDemo ? 'true' : undefined}
          onMouseEnter={() => {
            onSelectPreviewGroup(group)
            onSetFocusCol(0)
          }}
          onClick={() => {
            onSelectPreviewGroup(group)
            onSetFocusCol(1)
          }}
          className={[
            'flex w-full cursor-pointer items-center justify-between gap-1.5 rounded-[7px] px-2 py-1.5 text-left text-[12px] transition-colors',
            isPrev ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          <span className="flex min-w-0 items-center gap-1.5">
            <ProviderIcon iconKey={iconKeyForBackendStatus(ag)} size={16} />
            {!isDemo && (
              <span
                aria-hidden="true"
                data-cascader-dot="ready"
                className="size-[6px] shrink-0 rounded-full bg-green"
              />
            )}
            <span className="min-w-0 truncate" title={ag.display_name}>
              {ag.display_name}
            </span>
          </span>
          <span className="flex shrink-0 items-center gap-1">
            {group.isDirectGroup && group.models.length > 1 && (
              <span
                data-cascader-group-count={group.models.length}
                className="rounded bg-inset px-1 py-0.5 font-mono text-[9.5px] font-medium text-ink-3 tabular-nums ring-1 ring-line-soft"
              >
                {group.models.length}
              </span>
            )}
            {badgeKey && (
              <span
                data-cascader-group-badge={badgeKey}
                className="rounded bg-inset px-1 py-0.5 text-[9.5px] font-medium text-ink-3 ring-1 ring-line-soft"
              >
                {t(badgeKey)}
              </span>
            )}
            {isCur && <span className="size-1.5 rounded-full bg-ink-2" aria-hidden="true" />}
            <ChevronRight className="size-3 text-ink-3" aria-hidden="true" />
          </span>
        </button>
      )
    })

  return (
    <div className="grid min-h-0 flex-1 grid-cols-[minmax(150px,1.05fr)_minmax(180px,1.2fr)_minmax(150px,1fr)] divide-x divide-line-soft overflow-hidden">
      {/* Column 1: Agents / Direct Providers */}
      <div role="listbox" aria-label={t('cascader.colAgents')} data-cascader-col="agents" className="flex min-h-0 flex-col overflow-y-auto p-1.5">
        <div className="flex-1">
          {cliGroups.length > 0 && (
            <div className="mb-1" data-cascader-ready-section>
              <div className="px-2 py-1 text-[10px] font-semibold text-ink-3">{t('cascader.sectionAgents')}</div>
              {renderGroupRows(cliGroups)}
            </div>
          )}
          {directGroups.length > 0 && (
            <div className={cliGroups.length > 0 ? 'mt-1 border-t border-line-soft pt-1' : ''}>
              <div className="px-2 py-1 text-[10px] font-semibold text-ink-3">{t('cascader.sectionDirect')}</div>
              {renderGroupRows(directGroups)}
            </div>
          )}
          {unavailableGroups.length > 0 && (
            <div className="mt-1 border-t border-line-soft pt-1" data-cascader-setup-section>
              <div className="px-2 py-1 text-[10px] font-semibold text-ink-3">{t('cascader.sectionUnavailable')}</div>
              {unavailableGroups.map((group) => {
                const ag = group.primaryBackend
                const canConfigure = Boolean(onOpenEngines || onOpenSettingsProviders)
                return (
                  <div
                    key={group.groupKey}
                    data-cascader-unavailable={ag.backend_id}
                    data-cascader-group={group.groupKey}
                    data-dispatch-readiness={ag.dispatch_readiness ?? undefined}
                    className="flex items-center justify-between gap-1.5 rounded-[7px] px-2 py-1 text-[11.5px] text-ink-3"
                  >
                    <span className="flex min-w-0 items-center gap-1.5 opacity-75">
                      <ProviderIcon iconKey={iconKeyForBackendStatus(ag)} size={14} />
                      <span className="min-w-0 truncate" title={ag.display_name}>
                        {ag.display_name}
                      </span>
                    </span>
                    <span className="flex shrink-0 items-center gap-1">
                      {group.isDirectGroup && group.models.length > 1 && (
                        <span
                          data-cascader-group-count={group.models.length}
                          className="rounded bg-inset px-1 py-0.5 font-mono text-[9.5px] font-medium text-ink-3 tabular-nums ring-1 ring-line-soft"
                        >
                          {group.models.length}
                        </span>
                      )}
                      {canConfigure && (
                        <button
                          type="button"
                          data-cascader-configure={ag.backend_id}
                          onClick={() => handleConfigureUnavailable(ag)}
                          className="shrink-0 cursor-pointer text-[10.5px] font-medium text-ink-2 hover:underline"
                        >
                          {t('cascader.configureBtn')}
                        </button>
                      )}
                    </span>
                  </div>
                )
              })}
            </div>
          )}
        </div>

        {demoGroups.length > 0 && (
          <div className="mt-2 shrink-0 border-t border-line-soft pt-1.5" data-cascader-demo-section>
            <div className="px-2 py-0.5 text-[10px] font-medium text-ink-3">{t('cascader.sectionDemo')}</div>
            {renderGroupRows(demoGroups, true)}
          </div>
        )}
      </div>

      {/* Column 2: Models */}
      <div
        ref={modelsColRef}
        role="listbox"
        aria-label={t('cascader.colModels')}
        data-cascader-col="models"
        className="min-h-0 overflow-y-auto p-1.5"
      >
        {previewGroup &&
          previewItems.map((item) => {
            const mod = item.model
            const itemBackend = item.backend
            const key = item.key
            const isPrevMod = previewItem?.key === key
            const isActiveMod = itemBackend.backend_id === backendId && mod.id === modelId
            const spec = resolveVendorReasoning(mod, itemBackend.backend_id, itemBackend.brand_key, {
              strictAuthoritative: strictAppliedEffort,
            })
            const ctxShort = formatContextShort(mod.context_window)
            const displayLabel = mod.display_name || mod.id

            if (liveTurnActive && !isActiveMod) {
              return (
                <div
                  key={key}
                  id={`${baseId}-mod-${itemBackend.backend_id}-${mod.id}`}
                  role="option"
                  aria-selected={isPrevMod}
                  data-cascader-model={key}
                  data-select-model={key}
                  onMouseEnter={() => {
                    onSelectPreviewItem(key)
                    onSetFocusCol(1)
                  }}
                  className={[
                    'flex flex-col gap-1 rounded-[7px] px-2 py-1.5 transition-colors',
                    isPrevMod ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  <span className="truncate font-mono text-[11.5px] font-medium text-ink" title={displayLabel}>
                    {displayLabel}
                  </span>
                  <div className="flex items-center gap-1" data-midturn-switch-actions>
                    <Button size="xs" variant="default" data-switch-next={key} onClick={() => onCommit(item, resolveEffortFor(itemBackend, mod), 'next_turn_only')}>
                      {t('chat.backendSwitchNext')}
                    </Button>
                    <Button size="xs" variant="ink" data-switch-now={key} onClick={() => onCommit(item, resolveEffortFor(itemBackend, mod), 'abort_and_handoff')}>
                      {t('chat.backendSwitchNow')}
                    </Button>
                  </div>
                </div>
              )
            }

            return (
              <button
                key={key}
                id={`${baseId}-mod-${itemBackend.backend_id}-${mod.id}`}
                type="button"
                role="option"
                aria-selected={isPrevMod}
                data-cascader-model={key}
                data-select-model={key}
                data-active-model={isActiveMod ? 'true' : undefined}
                onMouseEnter={() => {
                  onSelectPreviewItem(key)
                  onSetFocusCol(1)
                }}
                onClick={() => onCommit(item, resolveEffortFor(itemBackend, mod), liveTurnActive ? 'next_turn_only' : undefined)}
                className={[
                  'flex w-full cursor-pointer flex-col gap-0.5 rounded-[7px] px-2 py-1.5 text-left transition-colors',
                  isPrevMod ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                ].join(' ')}
              >
                <div className="flex w-full items-center justify-between gap-1.5">
                  <span className="min-w-0 truncate font-mono text-[11.5px] font-medium text-ink" title={displayLabel}>
                    {displayLabel}
                  </span>
                  {isActiveMod && <Check className="size-3.5 shrink-0 text-ink" aria-hidden="true" />}
                </div>
                <div className="flex items-center justify-between gap-1 text-[10px] text-ink-3">
                  <span className="font-mono tabular-nums">{ctxShort ? `${ctxShort} ctx` : ''}</span>
                  <span className="truncate">
                    {spec.supported ? t('cascader.tiersCount', { count: spec.tiers.length }) : t('cascader.unsupportedShort')}
                  </span>
                </div>
              </button>
            )
          })}
      </div>

      {/* Column 3: Vendor-Native Reasoning Effort */}
      <div
        ref={effortColRef}
        role="listbox"
        aria-label={t(previewSpec.labelKey)}
        data-cascader-col="effort"
        data-slot="reasoning-effort-column"
        className="min-h-0 overflow-y-auto p-1.5"
      >
        {previewItem ? (
          !previewSpec.supported || previewSpec.tiers.length === 0 ? (
            <div data-cascader-effort-unsupported="true" className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5 text-[11.5px] text-ink-2">
              <div className="flex items-center gap-1.5 font-medium text-ink">
                <Lock className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
                <span className="min-w-0 truncate" title={previewItem.model.display_name || previewItem.model.id}>
                  {previewItem.model.display_name || previewItem.model.id}
                </span>
              </div>
              <p className="m-0 leading-relaxed text-ink-3">{t('reasoning.fixedDesc')}</p>
              <Button size="xs" variant="default" data-cascader-apply-unsupported onClick={() => onCommit(previewItem, null, liveTurnActive ? 'next_turn_only' : undefined)}>
                <Check className="size-3 shrink-0" />
                <span className="min-w-0 truncate">{t('cascader.applyModelBtn')}</span>
              </Button>
            </div>
          ) : (
            <div className="flex flex-col gap-0.5">
              {previewSpec.tiers.map((tier, idx) => {
                const isSelected = isPreviewCurrentModel && previewActiveEffort === tier.value
                const isFocused = focusCol === 2 && focusedEffortIdx === idx
                const isToggle = previewSpec.family === 'deepseek'
                return (
                  <button
                    key={tier.value}
                    id={`${baseId}-eff-${tier.value}`}
                    type="button"
                    role="option"
                    aria-selected={isSelected || isFocused}
                    data-cascader-effort={tier.value}
                    data-reasoning-option={tier.value}
                    onMouseEnter={() => {
                      onSetFocusCol(2)
                      onSetFocusedEffortIdx(idx)
                    }}
                    onClick={() => onCommit(previewItem, tier.value, liveTurnActive ? 'next_turn_only' : undefined)}
                    className={[
                      'flex w-full cursor-pointer items-center justify-between gap-2 rounded-[7px] px-2 py-1.5 text-left text-[12px] transition-colors',
                      isSelected ? 'bg-hover-2 font-medium text-ink ring-1 ring-line-strong' : isFocused ? 'bg-hover font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                    ].join(' ')}
                  >
                    <span className="flex min-w-0 items-center gap-1.5">
                      {isToggle ? <Brain className="size-3 shrink-0 text-ink-3" aria-hidden="true" /> : <Zap className="size-3 shrink-0 text-ink-3" aria-hidden="true" />}
                      <span className="min-w-0 truncate" title={tier.label}>{tier.label}</span>
                    </span>
                    <span className="flex shrink-0 items-center gap-1">
                      {tier.detail && <span className="font-mono text-[10px] text-ink-3 tabular-nums">{tier.detail}</span>}
                      {isSelected && <Check className="size-3 shrink-0 text-ink" aria-hidden="true" />}
                    </span>
                  </button>
                )
              })}
            </div>
          )
        ) : null}
      </div>
    </div>
  )
}
