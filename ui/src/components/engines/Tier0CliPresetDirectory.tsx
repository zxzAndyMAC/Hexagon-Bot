// V45 (INV-V45-13): Interactive 73-icon official CLI adapter preset directory.
// Exposes all 73 entries from ACP_CLI_ICON_CATALOG with search, group filters, dual-theme icons,
// and 1-step prefill into Tier0CliManifestSection (existing OKLCH tokens only, <= 180 L).
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Plus, Search } from 'lucide-react'
import { ACP_CLI_ICON_CATALOG, type AcpCliIconMeta } from '@/acpCliIcons'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Badge } from '@/components/ui/badge'
import { Input } from '@/components/ui/input'

export type PresetDirectoryGroup = 'all' | 'core' | 'ecosystem'

export interface Tier0CliPresetDirectoryProps {
  configuredIds?: ReadonlySet<string>
  onSelectPreset: (entry: AcpCliIconMeta) => void
}

export function Tier0CliPresetDirectory({
  configuredIds,
  onSelectPreset,
}: Tier0CliPresetDirectoryProps) {
  const { t } = useTranslation()
  const [query, setQuery] = useState('')
  const [group, setGroup] = useState<PresetDirectoryGroup>('all')

  const coreCount = useMemo(
    () => ACP_CLI_ICON_CATALOG.filter((e) => e.tier === 'core').length,
    [],
  )
  const ecosystemCount = ACP_CLI_ICON_CATALOG.length - coreCount

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    return ACP_CLI_ICON_CATALOG.filter((entry) => {
      if (group === 'core' && entry.tier !== 'core') return false
      if (group === 'ecosystem' && entry.tier === 'core') return false
      if (!q) return true
      return (
        entry.name.toLowerCase().includes(q) ||
        entry.vendor.toLowerCase().includes(q) ||
        entry.slug.toLowerCase().includes(q)
      )
    })
  }, [query, group])

  const groupTabs: Array<{ id: PresetDirectoryGroup; label: string; count: number }> = [
    { id: 'all', label: t('tier0Manifest.presetGroupAll'), count: ACP_CLI_ICON_CATALOG.length },
    { id: 'core', label: t('tier0Manifest.presetGroupCore'), count: coreCount },
    { id: 'ecosystem', label: t('tier0Manifest.presetGroupEcosystem'), count: ecosystemCount },
  ]

  return (
    <div
      data-slot="tier0-cli-preset-directory"
      className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)] ring-1 ring-line-soft"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <h4 className="text-[13px] font-semibold text-ink">
              {t('tier0Manifest.presetDirectoryTitle')}
            </h4>
            <Badge variant="line" className="font-mono tabular-nums" data-tier0-preset-total>
              {ACP_CLI_ICON_CATALOG.length}
            </Badge>
          </div>
          <p className="mt-0.5 text-[11.5px] text-ink-3">
            {t('tier0Manifest.presetDirectorySubtitle')}
          </p>
        </div>

        <div
          className="flex flex-wrap items-center gap-1"
          role="tablist"
          aria-label={t('tier0Manifest.presetDirectoryTitle')}
        >
          {groupTabs.map((tab) => {
            const active = group === tab.id
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={active}
                data-tier0-preset-group={tab.id}
                onClick={() => setGroup(tab.id)}
                className={[
                  'hx-focus inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] px-2 py-1 text-[11px] transition-colors',
                  active
                    ? 'bg-hover-2 font-medium text-ink'
                    : 'text-ink-3 hover:bg-hover hover:text-ink',
                ].join(' ')}
              >
                <span>{tab.label}</span>
                <span className="font-mono text-[10px] opacity-75 tabular-nums">{tab.count}</span>
              </button>
            )
          })}
        </div>
      </div>

      <div className="relative">
        <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-ink-3" />
        <Input
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t('tier0Manifest.presetSearchPlaceholder', {
            count: ACP_CLI_ICON_CATALOG.length,
          })}
          aria-label={t('tier0Manifest.presetSearchPlaceholder', {
            count: ACP_CLI_ICON_CATALOG.length,
          })}
          data-tier0-preset-search
          className="h-8 pl-8 text-[12px]"
        />
      </div>

      {filtered.length === 0 ? (
        <div
          data-slot="tier0-preset-empty"
          className="rounded-[var(--r-sm)] bg-inset px-3 py-5 text-center text-[12px] text-ink-3"
        >
          {t('tier0Manifest.presetNoMatches')}
        </div>
      ) : (
        <div
          data-slot="tier0-cli-preset-grid"
          className="grid max-h-[300px] grid-cols-1 gap-1.5 overflow-y-auto pr-0.5 sm:grid-cols-2 lg:grid-cols-3"
        >
          {filtered.map((entry) => {
            const isConfigured = Boolean(configuredIds?.has(entry.slug))
            return (
              <button
                key={entry.slug}
                type="button"
                data-tier0-preset-card={entry.slug}
                data-tier0-preset-tier={entry.tier}
                onClick={() => onSelectPreset(entry)}
                className="hx-focus flex min-w-0 cursor-pointer items-center gap-2.5 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-left transition-colors hover:bg-hover"
              >
                <ProviderIcon iconKey={entry.slug} size={20} />
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-1.5">
                    <span className="truncate text-[12px] font-medium text-ink">{entry.name}</span>
                  </div>
                  <div className="flex items-center gap-1.5 text-[10.5px] text-ink-3">
                    <span className="truncate">{entry.vendor}</span>
                    <Badge variant="line" className="shrink-0 px-1 py-0 text-[9.5px]">
                      {isConfigured
                        ? t('tier0Manifest.presetConfiguredBadge')
                        : entry.tier === 'core'
                          ? t('tier0Manifest.presetBuiltInBadge')
                          : t('tier0Manifest.presetEcosystemBadge')}
                    </Badge>
                  </div>
                </div>
                <Plus className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
              </button>
            )
          })}
        </div>
      )}
    </div>
  )
}
