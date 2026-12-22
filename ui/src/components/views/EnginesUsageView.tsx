// View 3: Engines & Usage Center (P0-3 decomposed coordinator, <= 500 lines).
// 2-Tab structure: `usage` (default: 5h/7d subscription quotas + 4 KPIs + trend chart + attribution)
// and `engines` (search, 6 filter pills, grid/list density, CLI updates, calm D37 cards).
import { useMemo, useState } from 'react'
import type { AgentBackendStatus } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { isBackendDispatchReady } from '@/components/engines/enginesHelpers'
import { EnginesToolbarAndUpdates } from './EnginesToolbarAndUpdates'
import { UsageAnalyticsTab } from '@/components/engines/UsageAnalyticsTab'
import { EnginesCatalogTab } from '@/components/engines/EnginesCatalogTab'
import { EngineGuideDialog } from '@/components/engines/EngineGuideDialog'

export function EnginesUsageView() {
  const backends = useAppStore((s) => s.backends)
  const backendFilter = useAppStore((s) => s.backendFilter)
  const enginesActiveTab = useAppStore((s) => s.enginesActiveTab)
  const enginesFilter = useAppStore((s) => s.enginesFilter)

  const [engineSearch, setEngineSearch] = useState('')
  const [guideTarget, setGuideTarget] = useState<AgentBackendStatus | null>(null)

  const filteredBackends = useMemo(() => {
    const q = engineSearch.trim().toLowerCase()
    return backends.filter((b) => {
      if (backendFilter && b.kind !== backendFilter) return false
      if (enginesFilter === 'ready' && !isBackendDispatchReady(b)) return false
      if (enginesFilter === 'action_needed' && isBackendDispatchReady(b)) return false
      if (enginesFilter === 'acp' && b.kind !== 'acp') return false
      if (enginesFilter === 'cli' && b.kind !== 'cli') return false
      if (enginesFilter === 'direct' && b.kind !== 'direct_llm') return false
      if (q && !b.display_name.toLowerCase().includes(q) && !b.backend_id.toLowerCase().includes(q)) {
        return false
      }
      return true
    })
  }, [backends, backendFilter, enginesFilter, engineSearch])

  return (
    <div data-slot="engines-usage-view" className="flex h-full flex-col overflow-y-auto p-6">
      <div className="mx-auto flex w-full max-w-[1040px] flex-col gap-5">
        <EnginesToolbarAndUpdates
          backends={backends}
          searchQuery={engineSearch}
          onSearchChange={setEngineSearch}
        />

        {enginesActiveTab === 'engines' ? (
          <EnginesCatalogTab filteredBackends={filteredBackends} onOpenGuide={setGuideTarget} />
        ) : (
          <UsageAnalyticsTab />
        )}
      </div>

      <EngineGuideDialog target={guideTarget} onClose={() => setGuideTarget(null)} />
    </div>
  )
}
