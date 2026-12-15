// Wave 3.3B Campaign 2B: MCP lazy `tool_search` exposure badge (D37 neutral pill, <= 100L).
// Accessible rule: NEVER set a label-only aria-label that masks the formatted exposed_schema_bytes value.
import { useTranslation } from 'react-i18next'
import type { SafeU64 } from '@hexagon/protocol-ts'
import { formatBytes } from '@/lib/formatBytes'

export interface McpLazySearchBadgeProps {
  serverId: string
  lazySearchActive?: boolean
  exposedSchemaBytes?: SafeU64 | null
}

export function McpLazySearchBadge({
  serverId,
  lazySearchActive,
  exposedSchemaBytes,
}: McpLazySearchBadgeProps) {
  const { t } = useTranslation()
  if (lazySearchActive !== true) return null

  return (
    <span
      data-mcp-lazy-badge={serverId}
      title={t('mcp.lazySearchTooltip')}
      className="inline-flex items-center gap-1 rounded-full bg-inset px-2 py-0.5 text-[11px] font-medium text-ink-2 ring-1 ring-line"
    >
      <span>{t('mcp.lazySearchBadge')}</span>
      {exposedSchemaBytes != null && (
        <span data-mcp-exposed-bytes className="font-mono text-[10.5px] text-ink-3 tabular-nums">
          {formatBytes(exposedSchemaBytes)}
        </span>
      )}
    </span>
  )
}
