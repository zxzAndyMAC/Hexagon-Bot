// Connectors, MCP Servers & Skills Settings Tab.
// Strictly routes `CompleteConnectorAuth` through `servicesSlice.connectConnector` (`uses_local_delegate`
// -> hex_command vs native -> hex_native_command with `credential_receipt_id: null`).
import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { Link2, Plug, RefreshCw, Sparkles, Unlink } from 'lucide-react'
import type { ConnectorKind, ConnectorStatus } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'

const AVAILABLE_CONNECTOR_KINDS: { kind: ConnectorKind; label: string; brandKey: string; defaultScopes: string[] }[] = [
  { kind: 'github', label: 'GitHub', brandKey: 'github', defaultScopes: ['repo', 'read:user'] },
  { kind: 'linear', label: 'Linear', brandKey: 'linear', defaultScopes: ['read', 'write'] },
  { kind: 'slack', label: 'Slack', brandKey: 'slack', defaultScopes: ['channels:read', 'chat:write'] },
  { kind: 'notion', label: 'Notion', brandKey: 'notion', defaultScopes: ['read_content'] },
  { kind: 'figma', label: 'Figma', brandKey: 'figma', defaultScopes: ['file_read'] },
  { kind: 'lark', label: 'Lark / Feishu', brandKey: 'lark', defaultScopes: ['im:message'] },
  { kind: 'composio', label: 'Composio', brandKey: 'composio', defaultScopes: ['tools:execute'] },
]

function connectorBadgeVariant(status: ConnectorStatus): 'ok' | 'warn' | 'err' | 'neutral' {
  if (status === 'connected') return 'ok'
  if (status === 'pending_auth' || status === 'expired') return 'warn'
  if (status === 'error') return 'err'
  return 'neutral'
}

export function ConnectorsMcpSkillsTab({ mode }: { mode: 'connectors' | 'mcp' | 'skills' }) {
  const { t } = useTranslation()
  const connectors = useAppStore((s) => s.connectors)
  const connectorAuthPendingId = useAppStore((s) => s.connectorAuthPendingId)
  const refreshConnectors = useAppStore((s) => s.refreshConnectors)
  const connectConnector = useAppStore((s) => s.connectConnector)
  const disconnectConnector = useAppStore((s) => s.disconnectConnector)
  const mcpServers = useAppStore((s) => s.mcpServers)
  const skillManifests = useAppStore((s) => s.skillManifests)
  const refreshMcpServers = useAppStore((s) => s.refreshMcpServers)
  const refreshSkills = useAppStore((s) => s.refreshSkills)

  useEffect(() => {
    void refreshConnectors()
  }, [refreshConnectors])

  if (mode === 'mcp') {
    return (
      <div className="flex min-w-0 flex-col gap-3" data-slot="settings-mcp-tab">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Plug className="size-4 text-ink-2" />
            <h3 className="text-[13px] font-semibold text-ink">
              {t('settings.mcpTitle', { count: mcpServers.length })}
            </h3>
          </div>
          <Button size="xs" variant="ghost" onClick={() => void refreshMcpServers(null)}>
            <RefreshCw className="size-3" />
            {t('common.refresh')}
          </Button>
        </div>

        {mcpServers.length === 0 ? (
          <div className="rounded-[var(--r-card)] bg-inset px-3 py-5 text-center text-[12px] text-ink-3">
            {t('settings.mcpEmpty')}
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            {mcpServers.map((srv) => (
              <div
                key={srv.server_id}
                className="flex items-center justify-between gap-3 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
              >
                <div className="flex min-w-0 items-center gap-2.5">
                  <ProviderIcon iconKey="mcp" size={20} />
                  <div className="min-w-0">
                    <div className="truncate text-[13px] font-medium text-ink">{srv.name}</div>
                    <div className="truncate font-mono text-[11px] text-ink-3">{srv.server_id}</div>
                  </div>
                </div>
                <Badge variant={srv.state.kind === 'warm' ? 'ok' : srv.state.kind === 'tripped' ? 'err' : 'neutral'}>
                  {srv.state.kind}
                </Badge>
              </div>
            ))}
          </div>
        )}
      </div>
    )
  }

  if (mode === 'skills') {
    const manifests = skillManifests
    return (
      <div className="flex min-w-0 flex-col gap-3" data-slot="settings-skills-tab">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Sparkles className="size-4 text-ink-2" />
            <h3 className="text-[13px] font-semibold text-ink">
              {t('settings.skillsTitle', { count: manifests.length })}
            </h3>
          </div>
          <Button size="xs" variant="ghost" onClick={() => void refreshSkills()}>
            <RefreshCw className="size-3" />
            {t('common.refresh')}
          </Button>
        </div>

        {manifests.length === 0 ? (
          <div className="rounded-[var(--r-card)] bg-inset px-3 py-5 text-center text-[12px] text-ink-3">
            {t('settings.skillsEmpty')}
          </div>
        ) : (
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            {manifests.map((sk) => (
              <div
                key={`${sk.scope.kind}:${sk.name}`}
                className="flex flex-col gap-1 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate text-[12.5px] font-medium text-ink">{sk.name}</span>
                  <Badge variant="neutral">{sk.scope.kind}</Badge>
                </div>
                <p className="line-clamp-2 text-[11.5px] text-ink-2">{sk.trigger_description}</p>
              </div>
            ))}
          </div>
        )}
      </div>
    )
  }

  // Connectors mode
  const existingByKind = new Map(connectors.map((c) => [c.kind, c]))

  return (
    <div className="flex min-w-0 flex-col gap-3" data-slot="settings-connectors-tab">
      <div className="flex items-center justify-between">
        <div>
          <h3 className="text-[13px] font-semibold text-ink">{t('connectors.title')}</h3>
          <p className="mt-0.5 text-[11.5px] text-ink-2">{t('connectors.subtitle')}</p>
        </div>
        <Button size="xs" variant="ghost" onClick={() => void refreshConnectors()}>
          <RefreshCw className="size-3" />
          {t('common.refresh')}
        </Button>
      </div>

      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
        {AVAILABLE_CONNECTOR_KINDS.map((item) => {
          const existing = existingByKind.get(item.kind)
          const isConnected = existing?.status === 'connected'
          const pending = connectorAuthPendingId === (existing?.id ?? item.kind)

          return (
            <div
              key={item.kind}
              data-connector-card={item.kind}
              className="flex min-w-0 items-center justify-between gap-2.5 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
            >
              <div className="flex min-w-0 items-center gap-2.5">
                <ProviderIcon iconKey={existing?.brand_key ?? item.brandKey} size={24} />
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5">
                    <span className="truncate text-[12.5px] font-medium text-ink">
                      {existing?.display_name ?? item.label}
                    </span>
                    {existing && (
                      <Badge variant={connectorBadgeVariant(existing.status)}>{existing.status}</Badge>
                    )}
                  </div>
                  <div className="truncate text-[11px] text-ink-3">
                    {existing?.account_display ?? t('connectors.notConnected')}
                  </div>
                </div>
              </div>

              {isConnected && existing ? (
                <Button
                  size="xs"
                  variant="ghost"
                  className="shrink-0 text-red-ink"
                  data-connector-disconnect={item.kind}
                  onClick={() => void disconnectConnector(existing.id, existing.rev)}
                >
                  <Unlink className="size-3" />
                  {t('connectors.disconnect')}
                </Button>
              ) : (
                <Button
                  size="xs"
                  variant="default"
                  loading={pending}
                  className="shrink-0"
                  data-connector-connect={item.kind}
                  onClick={() => void connectConnector(item.kind, item.defaultScopes, existing?.id ?? null)}
                >
                  <Link2 className="size-3" />
                  {t('connectors.connect')}
                </Button>
              )}
            </div>
          )
        })}
      </div>
    </div>
  )
}
