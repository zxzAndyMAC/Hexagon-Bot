// Wave 3.4A Redacted Audit Timeline Panel for Settings -> Diagnostics & Updates.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ChevronDown, ChevronUp, RefreshCw, Search, ShieldCheck } from 'lucide-react'
import type { AuditEventCategory } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Input } from '@/components/ui/input'

type AuditFilterPill = 'all' | 'guardian_review' | 'tool_approval' | 'recovery_decision'

const FILTER_PILLS: { id: AuditFilterPill; category: AuditEventCategory | null; labelKey: string }[] = [
  { id: 'all', category: null, labelKey: 'audit.filterAll' },
  { id: 'guardian_review', category: 'guardian_review', labelKey: 'audit.filterGuardian' },
  { id: 'tool_approval', category: 'tool_approval', labelKey: 'audit.filterApprovals' },
  { id: 'recovery_decision', category: 'recovery_decision', labelKey: 'audit.filterRecoverySystem' },
]

function categoryLabelKey(category: AuditEventCategory): string {
  switch (category) {
    case 'guardian_review':
      return 'audit.catGuardian'
    case 'tool_approval':
      return 'audit.catApproval'
    case 'recovery_decision':
      return 'audit.catRecovery'
    case 'security_settings':
      return 'audit.catSecurity'
    case 'config_import':
      return 'audit.catConfigImport'
    case 'ecosystem_import':
      return 'audit.catEcosystemImport'
    case 'storage_cleanup':
      return 'audit.catStorageCleanup'
    case 'app_upgrade':
      return 'audit.catAppUpgrade'
  }
}

export function AuditLogPanel() {
  const { t } = useTranslation()
  const auditEntries = useAppStore((s) => s.auditEntries)
  const auditHasMore = useAppStore((s) => s.auditHasMore)
  const auditLoading = useAppStore((s) => s.auditLoading)
  const loadAuditLog = useAppStore((s) => s.loadAuditLog)

  const [activePill, setActivePill] = useState<AuditFilterPill>('all')
  const [searchQuery, setSearchQuery] = useState('')
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({})

  useEffect(() => {
    const pill = FILTER_PILLS.find((p) => p.id === activePill)
    void loadAuditLog({
      filter: {
        category: pill?.category ?? null,
        search: searchQuery.trim() || null,
      },
      append: false,
      limit: 25,
    })
  }, [activePill, searchQuery, loadAuditLog])

  const handleLoadMore = () => {
    const pill = FILTER_PILLS.find((p) => p.id === activePill)
    void loadAuditLog({
      filter: {
        category: pill?.category ?? null,
        search: searchQuery.trim() || null,
      },
      append: true,
      limit: 25,
    })
  }

  return (
    <section
      data-slot="audit-log-panel"
      aria-label={t('audit.title')}
      className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <ShieldCheck className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
          <h3 className="truncate text-[13.5px] font-semibold text-ink">{t('audit.title')}</h3>
        </div>
        <IconButton
          size="sm"
          label={t('common.refresh')}
          loading={auditLoading}
          onClick={() => {
            const pill = FILTER_PILLS.find((p) => p.id === activePill)
            void loadAuditLog({
              filter: { category: pill?.category ?? null, search: searchQuery.trim() || null },
              append: false,
            })
          }}
        >
          <RefreshCw className="size-3.5" />
        </IconButton>
      </div>

      <div className="flex flex-col gap-2">
        <Input
          value={searchQuery}
          onChange={(e) => setSearchQuery(e.target.value)}
          placeholder={t('audit.searchPlaceholder')}
          aria-label={t('audit.searchPlaceholder')}
          data-audit-search-input
          leading={<Search className="size-3.5 text-ink-3" />}
          className="h-8 text-[12px]"
        />

        <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label={t('audit.filterLabel')}>
          {FILTER_PILLS.map((pill) => {
            const selected = activePill === pill.id
            return (
              <button
                key={pill.id}
                type="button"
                data-audit-filter={pill.id}
                aria-pressed={selected}
                onClick={() => setActivePill(pill.id)}
                className={[
                  'hx-focus max-w-full cursor-pointer truncate rounded-full px-2.5 py-1 text-[11.5px] transition-colors',
                  selected
                    ? 'bg-hover-2 font-medium text-ink ring-1 ring-line-strong'
                    : 'bg-inset text-ink-2 ring-1 ring-line-soft hover:bg-hover hover:text-ink',
                ].join(' ')}
                title={t(pill.labelKey)}
              >
                {t(pill.labelKey)}
              </button>
            )
          })}
        </div>
      </div>

      {auditEntries.length === 0 ? (
        <div className="rounded-[var(--r-sm)] bg-inset px-3 py-5 text-center text-[12px] text-ink-3">
          {auditLoading ? t('common.loading') : t('audit.empty')}
        </div>
      ) : (
        <div
          data-slot="audit-entry-list"
          className="divide-y divide-line-soft overflow-hidden rounded-[var(--r-sm)] bg-inset shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          {auditEntries.map((entry) => {
            const expanded = Boolean(expandedIds[entry.entry_id])
            const tsLabel = new Date(entry.created_at_ms).toLocaleTimeString([], {
              hour: '2-digit',
              minute: '2-digit',
            })
            return (
              <div key={entry.entry_id} data-audit-entry={entry.entry_id} className="px-3 py-2 text-[12px]">
                <div className="flex items-center justify-between gap-2">
                  <div className="flex min-w-0 flex-1 items-center gap-2">
                    <span className="shrink-0 font-mono text-[11px] tabular-nums text-ink-3">{tsLabel}</span>
                    <Badge variant="neutral" className="shrink-0">
                      <span className="truncate">{t(categoryLabelKey(entry.category))}</span>
                    </Badge>
                    <span className="min-w-0 flex-1 truncate font-medium text-ink" title={entry.title}>
                      {entry.title}
                    </span>
                  </div>
                  <button
                    type="button"
                    data-audit-expand-btn={entry.entry_id}
                    aria-expanded={expanded}
                    aria-label={t('audit.toggleDetail')}
                    onClick={() =>
                      setExpandedIds((prev) => ({ ...prev, [entry.entry_id]: !prev[entry.entry_id] }))
                    }
                    className="hx-focus inline-flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-ink-3 hover:bg-hover hover:text-ink"
                  >
                    <span className="font-mono text-[10.5px]">{entry.outcome}</span>
                    {expanded ? <ChevronUp className="size-3" /> : <ChevronDown className="size-3" />}
                  </button>
                </div>
                {expanded && (
                  <p
                    data-audit-detail={entry.entry_id}
                    className="mt-1.5 mb-0 rounded bg-surface px-2.5 py-1.5 text-[11.5px] leading-relaxed text-ink-2 ring-1 ring-line-soft"
                  >
                    {entry.detail}
                  </p>
                )}
              </div>
            )
          })}
        </div>
      )}

      {auditHasMore && (
        <div className="flex justify-center">
          <Button
            size="xs"
            variant="default"
            loading={auditLoading}
            data-audit-load-more-btn
            onClick={handleLoadMore}
          >
            {t('audit.loadMore')}
          </Button>
        </div>
      )}
    </section>
  )
}
