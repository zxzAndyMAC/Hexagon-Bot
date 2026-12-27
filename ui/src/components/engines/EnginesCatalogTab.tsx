// Engine Catalog Tab (P0-3): D37 neutral engine cards with collapsible diagnostics,
// Probe All action, and grid/list density views.
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { AgentBackendStatus } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import {
  authStateLabel,
  effectiveDispatchReadiness,
  engineComplianceNotice,
  executionReadinessNote,
  fmtTime,
  installStateLabel,
  isDriverUnsupported,
  isUpstreamUnsupported,
  protocolStateLabel,
  quotaBarToneClass,
  readinessBadgeMeta,
  subBadgeMeta,
} from './enginesHelpers'
import { HexCliStatusCard } from './HexCliStatusCard'
import { Tier0CliManifestSection } from './Tier0CliManifestSection'

export function EnginesCatalogTab({
  filteredBackends,
  onOpenGuide,
}: {
  filteredBackends: AgentBackendStatus[]
  onOpenGuide: (backend: AgentBackendStatus) => void
}) {
  const { t } = useTranslation()
  const probingBackends = useAppStore((s) => s.probingBackends)
  const probeAllBackends = useAppStore((s) => s.probeAllBackends)
  const usageReport = useAppStore((s) => s.usageReport)
  const enginesViewMode = useAppStore((s) => s.enginesViewMode)

  const [expandedDiagnostics, setExpandedDiagnostics] = useState<Record<string, boolean>>({})

  const speedByBackend = useMemo(() => {
    const map = new Map<string, number>()
    for (const row of usageReport?.attribution ?? []) {
      if (row.backend_id && row.avg_tok_per_sec != null && !map.has(row.backend_id)) {
        map.set(row.backend_id, row.avg_tok_per_sec)
      }
    }
    return map
  }, [usageReport])

  return (
    <section aria-label={t('engines.sectionBackends')} className="flex flex-col gap-3" data-slot="engines-catalog-tab">
      <HexCliStatusCard />

      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="text-[16px] font-semibold tracking-[-.01em] text-ink">
          {t('engines.sectionBackends')}
        </h2>
        <Button
          size="sm"
          variant="primary"
          loading={probingBackends}
          data-probe-all-btn
          onClick={() => void probeAllBackends()}
        >
          <Icon name="refresh" size={13} />
          {probingBackends ? t('engines.probing') : t('engines.probeAll')}
        </Button>
      </div>

      <div
        className={
          enginesViewMode === 'list'
            ? 'flex flex-col gap-2'
            : 'grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-3'
        }
        data-slot="backend-grid"
      >
        {filteredBackends.map((b) => {
          const readiness = effectiveDispatchReadiness(b)
          const driverUnsupported = isDriverUnsupported(b)
          const upstreamUnsupported = isUpstreamUnsupported(b)
          const execNote = executionReadinessNote(b)
          const complianceNotice = engineComplianceNotice(b)
          const execKind = b.execution_readiness?.kind ?? 'legacy'
          const rMeta = readinessBadgeMeta(b, t)
          const quotaEst = b.quota?.source === 'estimated'
          const avgSpeed = speedByBackend.get(b.backend_id) ?? null
          const diagOpen = Boolean(expandedDiagnostics[b.backend_id])
          const needsInstall =
            !driverUnsupported &&
            (b.execution_readiness?.kind === 'install_required' ||
              (b.execution_readiness == null && b.ui_status.primary === 'not_installed'))
          const needsAuth =
            !driverUnsupported &&
            (b.execution_readiness?.kind === 'auth_required' ||
              (b.execution_readiness == null && b.ui_status.primary === 'unauthenticated'))
          const primaryActionLabel = driverUnsupported
            ? t('engines.actionViewDetails')
            : needsInstall
              ? t('engines.actionInstall')
              : needsAuth
                ? b.kind === 'direct_llm'
                  ? t('engines.actionBindKey')
                  : t('engines.actionLogin')
                : t('engines.actionGuide')
          const primaryActionVariant = !driverUnsupported && (needsInstall || needsAuth) ? 'primary' : 'default'

          return (
            <Card
              key={b.backend_id}
              data-backend-card={b.backend_id}
              data-primary-state={b.ui_status.primary}
              data-dispatch-readiness={readiness}
              data-execution-readiness={execKind}
              data-dispatch-disabled={upstreamUnsupported ? 'true' : undefined}
              className={[
                'flex flex-col',
                upstreamUnsupported ? 'bg-inset opacity-75' : '',
              ].join(' ')}
            >
              <CardHeader className="flex flex-row items-center justify-between gap-2 pb-2">
                <div className="flex min-w-0 items-center gap-2.5">
                  <ProviderIcon iconKey={iconKeyForBackendStatus(b)} size={28} />
                  <CardTitle className="truncate">{b.display_name}</CardTitle>
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  <Badge variant="neutral" data-engine-status-pill>
                    <Dot
                      tone={rMeta.dot}
                      data-readiness-dot={rMeta.dot === 'on' ? 'ready' : rMeta.dot}
                    />
                    <span>{rMeta.label}</span>
                  </Badge>
                  {rMeta.microBadge && (
                    <Badge variant="line" data-engine-mode-badge={readiness}>
                      {rMeta.microBadge}
                    </Badge>
                  )}
                </div>
              </CardHeader>

              <CardContent className="flex flex-1 flex-col gap-3 pt-0">
                {execNote && (
                  <div
                    data-execution-readiness-note={execNote.kind}
                    className={[
                      'rounded-[var(--r-sm)] px-2.5 py-1.5 text-[11.5px] leading-snug ring-1 ring-line-soft',
                      execNote.kind === 'unsupported_upstream'
                        ? 'bg-surface text-ink-3'
                        : execNote.kind === 'experimental'
                          ? 'bg-inset text-orange-ink'
                          : 'bg-inset text-ink-2',
                    ].join(' ')}
                  >
                    {execNote.text}
                  </div>
                )}
                {complianceNotice && (
                  <div
                    role="note"
                    data-engine-compliance-notice={complianceNotice.id}
                    className="rounded-[var(--r-sm)] bg-inset px-2.5 py-1.5 text-[11.5px] leading-snug text-ink-2 ring-1 ring-line-soft"
                  >
                    {t(complianceNotice.i18nKey)}
                  </div>
                )}
                {(b.quota?.remaining_percent != null || avgSpeed != null) && (
                  <div className="flex flex-col gap-1.5">
                    <div className="flex items-center justify-between text-[11.5px]">
                      <span className="text-ink-3">
                        {b.quota?.remaining_percent != null
                          ? t('sidebar.usageCardQuota')
                          : t('engines.colSpeed')}
                      </span>
                      <span className="flex items-center gap-2 font-mono text-ink tabular-nums">
                        {avgSpeed != null && (
                          <span className="text-ink-2">{avgSpeed.toFixed(1)} tok/s</span>
                        )}
                        {b.quota?.remaining_percent != null && (
                          <span>
                            {quotaEst ? '~' : ''}
                            {Math.round(b.quota.remaining_percent)}%
                          </span>
                        )}
                      </span>
                    </div>
                    {b.quota?.remaining_percent != null && (
                      <div
                        className="h-[3px] w-full overflow-hidden rounded-full bg-inset"
                        aria-label={b.display_name}
                      >
                        <div
                          className={`h-full rounded-full transition-[width] duration-200 ${quotaBarToneClass(b.quota.remaining_percent)}`}
                          style={{ width: `${Math.max(0, Math.min(100, b.quota.remaining_percent))}%` }}
                        />
                      </div>
                    )}
                  </div>
                )}

                <div className="mt-auto flex items-center justify-between gap-2 pt-1">
                  <Collapsible
                    open={diagOpen}
                    onOpenChange={(open) =>
                      setExpandedDiagnostics((prev) => ({ ...prev, [b.backend_id]: open }))
                    }
                    className="min-w-0 flex-1"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <CollapsibleTrigger asChild>
                        <button
                          type="button"
                          data-engine-diagnostics-trigger={b.backend_id}
                          aria-expanded={diagOpen}
                          className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] text-[11.5px] text-ink-3 hover:text-ink"
                        >
                          <span>{t('engines.diagnosticsToggle')}</span>
                          <Icon name={diagOpen ? 'chevron-up' : 'chevron-down'} size={12} />
                        </button>
                      </CollapsibleTrigger>

                      <Button
                        size="xs"
                        variant={primaryActionVariant}
                        data-open-guide-btn={b.backend_id}
                        data-driver-unsupported={driverUnsupported ? 'true' : undefined}
                        onClick={() => onOpenGuide(b)}
                      >
                        {primaryActionLabel}
                      </Button>
                    </div>

                    <CollapsibleContent>
                      <div
                        data-engine-diagnostics={b.backend_id}
                        className="mt-2.5 flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11.5px]"
                      >
                        <div className="grid grid-cols-3 gap-1.5">
                          <div>
                            <div className="text-ink-3">{t('engines.axisInstall')}</div>
                            <div className="font-medium text-ink">
                              {installStateLabel(b.orthogonal.installation, t)}
                            </div>
                          </div>
                          <div>
                            <div className="text-ink-3">{t('engines.axisAuth')}</div>
                            <div className="font-medium text-ink">
                              {authStateLabel(b.orthogonal.auth, t)}
                            </div>
                          </div>
                          <div>
                            <div className="text-ink-3">{t('engines.axisProtocol')}</div>
                            <div className="font-medium text-ink">
                              {protocolStateLabel(b.orthogonal.protocol, t)}
                            </div>
                          </div>
                        </div>

                        {(b.ui_status.sub_badges.length > 0 || b.orthogonal.protocol.kind === 'unknown') && (
                          <div className="flex flex-wrap gap-1" data-sub-badges>
                            {b.ui_status.sub_badges.map((sb) => {
                              const meta = subBadgeMeta(sb, t)
                              return (
                                <Badge key={sb} variant="neutral" data-sub-badge={sb}>
                                  <Dot tone={meta.dot} />
                                  {meta.label}
                                </Badge>
                              )
                            })}
                            {b.orthogonal.protocol.kind === 'unknown' && (
                              <Badge variant="line" data-protocol-unknown>
                                {t('engines.axisProtocol')}: {t('common.unknown')}
                              </Badge>
                            )}
                          </div>
                        )}

                        <div className="flex items-center justify-between gap-2 text-[11px] text-ink-3">
                          <span>
                            {b.orthogonal.privilege_boundary === 'local_user_privilege'
                              ? t('engines.privilegeLocal')
                              : t('engines.privilegeHelper')}
                          </span>
                          <span className="font-mono tabular-nums">
                            {t('engines.lastProbed', { time: fmtTime(b.orthogonal.inspected_at_ms) })}
                          </span>
                        </div>
                      </div>
                    </CollapsibleContent>
                  </Collapsible>
                </div>
              </CardContent>
            </Card>
          )
        })}
      </div>

      <Tier0CliManifestSection />
    </section>
  )
}
