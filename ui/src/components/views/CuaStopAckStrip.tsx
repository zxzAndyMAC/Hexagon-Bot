// Shared four-state CuaEmergencyStopAck receipt strip rendered in both CuaStatusCapsule
// and BrowserCuaSidecar. Strictly distinguishes draining / stopped / quarantined / rejected,
// plus scope, affected_run_count, trigger source, and optional reason.
import { useTranslation } from 'react-i18next'
import type { CuaEmergencyStopAck } from '@hexagon/protocol-ts'
import type { CuaStopTriggerSource } from '@/transport'
import { Icon } from '@/components/Icon'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Button } from '@/components/ui/button'

export function CuaStopAckStrip({
  ack,
  source,
  onDismiss,
}: {
  ack: CuaEmergencyStopAck
  source: CuaStopTriggerSource | null
  onDismiss?: () => void
}) {
  const { t } = useTranslation()

  const scopeLabel =
    ack.scope === 'local_cua_and_browser_write_leases'
      ? t('cua.scopeLocalAndBrowser')
      : t('cua.scopeSessionOnly')

  const sourceLabel =
    source === 'host_hotkey' ? t('cua.sourceHostHotkey') : source === 'ui_button' ? t('cua.sourceUiButton') : null

  const outcomeBadge = (() => {
    switch (ack.outcome) {
      case 'draining':
        return (
          <Badge variant="warn" loading data-cua-stop-outcome="draining">
            {t('cua.outcomeDraining')}
          </Badge>
        )
      case 'stopped':
        return (
          <Badge variant="ok" data-cua-stop-outcome="stopped">
            <Dot tone="on" />
            {t('cua.outcomeStopped')}
          </Badge>
        )
      case 'quarantined':
        return (
          <Badge variant="flag" data-cua-stop-outcome="quarantined">
            <Icon name="shield" size={12} />
            {t('cua.outcomeQuarantined')}
          </Badge>
        )
      case 'rejected':
        return (
          <Badge variant="err" data-cua-stop-outcome="rejected">
            <Icon name="circle-x" size={12} />
            {t('cua.outcomeRejected')}
          </Badge>
        )
    }
  })()

  const containerTone =
    ack.outcome === 'quarantined'
      ? 'bg-orange-tint text-orange-ink'
      : ack.outcome === 'rejected'
        ? 'bg-red-tint text-red-ink'
        : ack.outcome === 'draining'
          ? 'bg-orange-tint text-orange-ink'
          : 'bg-inset text-ink-2'

  return (
    <div
      data-slot="cua-stop-ack"
      data-cua-stop-outcome={ack.outcome}
      data-cua-stop-scope={ack.scope}
      data-cua-stop-affected={ack.affected_run_count}
      data-cua-stop-source={source ?? ''}
      role={ack.outcome === 'quarantined' || ack.outcome === 'rejected' ? 'alert' : 'status'}
      className={`flex flex-col gap-1 rounded-[var(--r-sm)] px-2.5 py-2 text-[11.5px] ${containerTone}`}
    >
      <div className="flex flex-wrap items-center gap-1.5">
        {outcomeBadge}
        <span className="font-medium" data-cua-stop-scope-label>
          {scopeLabel}
        </span>
        <span className="font-mono tabular-nums" data-cua-stop-affected-label>
          {t('cua.affectedRuns', { count: ack.affected_run_count })}
        </span>
        {ack.outcome !== 'rejected' && (
          <span className="font-mono tabular-nums text-ink-3">
            {t('cua.frozenLatency', { ms: ack.frozen_within_ms })}
          </span>
        )}
        {sourceLabel && (
          <Badge variant="line" className="h-[18px] px-1.5 text-[10.5px]">
            {sourceLabel}
          </Badge>
        )}
        {onDismiss && (
          <Button size="xs" variant="ghost" className="ml-auto h-5 px-1.5 text-[11px]" onClick={onDismiss}>
            {t('common.close')}
          </Button>
        )}
      </div>
      {ack.reason && (
        <div className="text-[11.5px]" data-cua-stop-reason>
          {ack.reason}
        </div>
      )}
    </div>
  )
}
