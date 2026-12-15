// Unified Agent -> Model -> Reasoning Effort Picker (D34, D35, D37).
// Preserves W1/W2 backend-popover selectors (`data-backend-capsule`, `data-slot="backend-popover"`,
// `data-select-model`, `data-switch-next`, `data-switch-now`, `data-midturn-switch-actions`) while
// delivering the D34 vendor-authentic Reasoning Effort column and Agent filter tabs.
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { AgentBackendStatus, MidTurnSwitchPolicy } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { iconKeyForBackend } from '@/providerIcons'
import { resolveVendorReasoningSpec } from '@/lib/reasoning'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'

export function UnifiedModelPickerPopover({
  sessionId,
  backends,
  activeBackend,
  activeModel,
  liveTurnActive,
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
  open: boolean
  onOpenChange: (open: boolean) => void
  onCloseAutoFocus?: (e: Event) => void
  onSelect: (backendId: string, modelId: string, policy: MidTurnSwitchPolicy) => void
}) {
  const { t } = useTranslation()
  const reasoningBySession = useAppStore((s) => s.reasoningEffortBySession)
  const setReasoningEffort = useAppStore((s) => s.setReasoningEffort)
  const [filterBackendId, setFilterBackendId] = useState<string | null>(null)

  const activeBackendId = activeBackend?.backend_id ?? backends[0]?.backend_id ?? 'claude-code'
  const vendorSpec = resolveVendorReasoningSpec(
    { id: activeModel, effort_spec: { kind: 'unknown' } },
    activeBackendId,
  )
  const currentEffort =
    (sessionId ? reasoningBySession[sessionId] : undefined) ?? vendorSpec.defaultValue ?? ''
  const activeOpt = vendorSpec.options.find((o) => o.value === currentEffort) ?? vendorSpec.options[0]

  const visibleBackends = filterBackendId
    ? backends.filter((b) => b.backend_id === filterBackendId)
    : backends

  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>
        <button
          type="button"
          data-backend-capsule
          className={[
            'hx-focus inline-flex h-[26px] max-w-[244px] cursor-pointer items-center gap-1.5 rounded-full px-2 text-[11.5px] transition-colors',
            open
              ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
              : 'bg-canvas/75 text-ink-2 hover:bg-hover-2 hover:text-ink',
          ].join(' ')}
        >
          <ProviderIcon iconKey={iconKeyForBackend(activeBackend?.backend_id)} size={14} />
          <span className="truncate font-medium text-ink">
            {activeBackend?.display_name ?? t('chat.backendCapsule')} · {activeModel}
          </span>
          {activeOpt && (
            <span className="shrink-0 text-[11px] text-ink-3">
              · {activeOpt.shortLabel}
            </span>
          )}
          <Icon name="chevron-down" size={11} className="shrink-0 text-ink-3" />
        </button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        className="w-[min(560px,calc(100vw-32px))] p-0"
        data-slot="backend-popover"
        onCloseAutoFocus={onCloseAutoFocus}
      >
        <div className="flex items-center justify-between gap-2 border-b border-line-soft px-3 py-2">
          <span className="shrink-0 text-[11.5px] font-medium text-ink-2">{t('chat.backendSwitchTitle')}</span>
          <div className="flex items-center gap-1 overflow-x-auto">
            <button
              type="button"
              onClick={() => setFilterBackendId(null)}
              className={[
                'hx-focus cursor-pointer rounded-[var(--r-xs)] px-2 py-0.5 text-[11px]',
                filterBackendId === null ? 'bg-hover font-medium text-ink' : 'text-ink-3 hover:text-ink',
              ].join(' ')}
            >
              {t('common.all')}
            </button>
            {backends.map((b) => (
              <button
                key={b.backend_id}
                type="button"
                onClick={() => setFilterBackendId((cur) => (cur === b.backend_id ? null : b.backend_id))}
                className={[
                  'hx-focus inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] px-1.5 py-0.5 text-[11px]',
                  filterBackendId === b.backend_id
                    ? 'bg-hover font-medium text-ink'
                    : 'text-ink-3 hover:text-ink',
                ].join(' ')}
              >
                <ProviderIcon iconKey={iconKeyForBackend(b.backend_id)} size={14} />
                <span className="max-w-[80px] truncate">{b.display_name}</span>
              </button>
            ))}
          </div>
        </div>

        <div className="grid max-h-[340px] grid-cols-[1fr_172px] divide-x divide-line-soft">
          {/* Column 1+2: Engines & Models */}
          <div className="overflow-y-auto p-2">
            <div className="flex flex-col gap-2">
              {visibleBackends.map((b) => {
                const models = b.available_models.length > 0 ? b.available_models : ['default']
                return (
                  <div key={b.backend_id} className="flex flex-col gap-0.5">
                    <div className="flex items-center gap-1.5 px-1.5 py-0.5 text-[11.5px] font-medium text-ink-3">
                      <ProviderIcon iconKey={iconKeyForBackend(b.backend_id)} size={16} />
                      <span className="truncate">{b.display_name}</span>
                    </div>
                    {models.map((model: string) => {
                      const isActive =
                        activeBackend?.backend_id === b.backend_id && activeModel === model
                      if (!liveTurnActive) {
                        return (
                          <button
                            key={`${b.backend_id}:${model}`}
                            type="button"
                            data-select-model={`${b.backend_id}:${model}`}
                            data-active-model={isActive ? 'true' : undefined}
                            aria-current={isActive ? 'true' : undefined}
                            onClick={() => onSelect(b.backend_id, model, 'next_turn_only')}
                            className={[
                              'hx-focus flex h-8 w-full cursor-pointer items-center justify-between gap-2 rounded-[7px] px-2 text-left text-[12px] hover:bg-hover',
                              isActive ? 'bg-hover font-medium text-ink' : 'text-ink-2 hover:text-ink',
                            ].join(' ')}
                          >
                            <span className="truncate font-mono">{model}</span>
                            {isActive && <Icon name="check" size={13} className="shrink-0 text-accent-ink" />}
                          </button>
                        )
                      }
                      return (
                        <div
                          key={`${b.backend_id}:${model}`}
                          data-select-model={`${b.backend_id}:${model}`}
                          data-active-model={isActive ? 'true' : undefined}
                          className={[
                            'flex items-center justify-between gap-2 rounded-[7px] px-2 py-1.5',
                            isActive ? 'bg-hover' : 'hover:bg-hover',
                          ].join(' ')}
                        >
                          <div className="flex min-w-0 items-center gap-1.5">
                            {isActive && <Icon name="check" size={12} className="shrink-0 text-accent-ink" />}
                            <span className="truncate font-mono text-[11.5px] text-ink">{model}</span>
                          </div>
                          {!isActive && (
                            <div className="flex shrink-0 gap-1" data-midturn-switch-actions>
                              <Button
                                size="xs"
                                variant="default"
                                data-switch-next={`${b.backend_id}:${model}`}
                                onClick={() => onSelect(b.backend_id, model, 'next_turn_only')}
                              >
                                {t('chat.backendSwitchNext')}
                              </Button>
                              <Button
                                size="xs"
                                variant="primary"
                                data-switch-now={`${b.backend_id}:${model}`}
                                onClick={() => onSelect(b.backend_id, model, 'abort_and_handoff')}
                              >
                                {t('chat.backendSwitchNow')}
                              </Button>
                            </div>
                          )}
                        </div>
                      )
                    })}
                  </div>
                )
              })}
            </div>
          </div>

          {/* Column 3: Vendor-Authentic Reasoning Effort (D34) */}
          <div className="overflow-y-auto p-2" data-slot="reasoning-effort-column">
            <div className="mb-1.5 px-1.5 text-[10.5px] font-medium uppercase tracking-wider text-ink-3">
              {t(vendorSpec.labelKey)}
            </div>
            {vendorSpec.options.length === 0 ? (
              <div className="px-1.5 py-2 text-[11.5px] text-ink-3">
                {t('reasoning.fixedDesc')}
              </div>
            ) : (
              <div className="flex flex-col gap-0.5">
                {vendorSpec.options.map((opt) => {
                  const selected = currentEffort === opt.value
                  return (
                    <button
                      key={opt.value}
                      type="button"
                      data-reasoning-option={opt.value}
                      aria-pressed={selected}
                      onClick={() => sessionId && setReasoningEffort(sessionId, opt.value)}
                      className={[
                        'hx-focus flex w-full cursor-pointer flex-col gap-0.5 rounded-[7px] px-2 py-1.5 text-left transition-colors',
                        selected ? 'bg-hover text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                      ].join(' ')}
                    >
                      <div className="flex items-center justify-between gap-1 text-[12px] font-medium">
                        <span>{opt.label}</span>
                        {selected && <Icon name="check" size={12} className="shrink-0 text-accent-ink" />}
                      </div>
                      {opt.detail && (
                        <span className="text-[10.5px] leading-snug text-ink-3">{opt.detail}</span>
                      )}
                    </button>
                  )
                })}
              </div>
            )}
          </div>
        </div>
      </PopoverContent>
    </Popover>
  )
}
