// Connectors, Centralized MCP Multiplexer & Declarative Skills Settings Tab.
// - CompleteConnectorAuth routed strictly by `plan.uses_local_delegate`
// - AddMcpServer & CreateSkill ALWAYS route via `hex_native_command` (zero plaintext secrets)
// - Full MCP lifecycle controls (Start/Stop/Reclaim/Remove) & Skills Catalog relocated from EnginesUsageView.
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Download, Link2, Plug, Plus, RefreshCw, Sparkles, Terminal, Trash2, Unlink } from 'lucide-react'
import type { ConnectorKind, ConnectorStatus, McpServerState, SkillScope } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { validateSkillDraftInput } from '@/stores/appSettingsSlice'
import { formatBytes } from '@/lib/formatBytes'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { ProviderIcon } from '@/components/ProviderIcon'
import { GitHubAvatar } from '@/components/ui/GitHubAvatar'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { McpLazySearchBadge } from './McpLazySearchBadge'
import { ExternalMcpSection } from './ExternalMcpSection'
import { UserHooksSection } from './UserHooksSection'
import { Input, Textarea } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'

const AVAILABLE_CONNECTOR_KINDS: { kind: ConnectorKind; label: string; brandKey: string; defaultScopes: string[] }[] = [
  { kind: 'github', label: 'GitHub', brandKey: 'github', defaultScopes: ['repo', 'read:user'] },
  { kind: 'linear', label: 'Linear', brandKey: 'linear', defaultScopes: ['read', 'write'] },
  { kind: 'slack', label: 'Slack', brandKey: 'slack', defaultScopes: ['channels:read', 'chat:write'] },
  { kind: 'notion', label: 'Notion', brandKey: 'notion', defaultScopes: ['read_content'] },
  { kind: 'figma', label: 'Figma', brandKey: 'figma', defaultScopes: ['file_read'] },
  { kind: 'lark', label: 'Lark / Feishu', brandKey: 'lark', defaultScopes: ['im:message'] },
  { kind: 'composio', label: 'Composio', brandKey: 'composio', defaultScopes: ['tools:execute'] },
]

function connectorDotTone(status: ConnectorStatus): 'on' | 'warn' | 'err' | 'off' {
  if (status === 'connected') return 'on'
  if (status === 'pending_auth' || status === 'expired') return 'warn'
  if (status === 'error') return 'err'
  return 'off'
}

function mcpStateMeta(
  state: McpServerState,
  t: (k: string) => string,
): { dot: 'off' | 'info' | 'on' | 'warn' | 'err'; label: string } {
  switch (state.kind) {
    case 'dormant':
      return { dot: 'off', label: t('mcp.stateDormant') }
    case 'starting':
      return { dot: 'info', label: t('mcp.stateStarting') }
    case 'warm':
      return { dot: 'on', label: t('mcp.stateWarm') }
    case 'draining':
      return { dot: 'warn', label: t('mcp.stateDraining') }
    case 'tripped':
      return { dot: 'err', label: t('mcp.stateTripped') }
  }
}

function skillScopeLabel(scope: SkillScope, t: (k: string) => string): string {
  switch (scope.kind) {
    case 'global':
      return t('skills.scopeGlobal')
    case 'workspace':
      return t('skills.scopeWorkspace')
    case 'bot':
      return t('skills.scopeBot')
  }
}

export function ConnectorsMcpSkillsTab({ mode }: { mode: 'connectors' | 'mcp' | 'skills' }) {
  const { t } = useTranslation()
  const connectors = useAppStore((s) => s.connectors)
  const connectorAuthPendingId = useAppStore((s) => s.connectorAuthPendingId)
  const refreshConnectors = useAppStore((s) => s.refreshConnectors)
  const connectConnector = useAppStore((s) => s.connectConnector)
  const disconnectConnector = useAppStore((s) => s.disconnectConnector)
  const mcpServers = useAppStore((s) => s.mcpServers)
  const mcpControllingId = useAppStore((s) => s.mcpControllingId)
  const controlMcpServer = useAppStore((s) => s.controlMcpServer)
  const addMcpServer = useAppStore((s) => s.addMcpServer)
  const removeMcpServer = useAppStore((s) => s.removeMcpServer)
  const skillManifests = useAppStore((s) => s.skillManifests)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const createSkill = useAppStore((s) => s.createSkill)
  const skillCreateError = useAppStore((s) => s.skillCreateError)
  const clearSkillCreateError = useAppStore((s) => s.clearSkillCreateError)
  const deleteSkill = useAppStore((s) => s.deleteSkill)
  const refreshMcpServers = useAppStore((s) => s.refreshMcpServers)
  const refreshSkills = useAppStore((s) => s.refreshSkills)
  const slashCommands = useAppStore((s) => s.slashCommands)
  const refreshSlashCommands = useAppStore((s) => s.refreshSlashCommands)
  const setEcosystemImportOpen = useAppStore((s) => s.setEcosystemImportOpen)

  // Add MCP form state (key-name-only env_keys + secret_refs; zero plaintext secrets)
  const [showAddMcp, setShowAddMcp] = useState(false)
  const [mcpName, setMcpName] = useState('')
  const [mcpTransportKind, setMcpTransportKind] = useState<'stdio' | 'streamable_http'>('stdio')
  const [mcpCommand, setMcpCommand] = useState('')
  const [mcpArgs, setMcpArgs] = useState('')
  const [mcpEnvKeys, setMcpEnvKeys] = useState('')
  const [mcpEndpoint, setMcpEndpoint] = useState('')
  const [mcpAdding, setMcpAdding] = useState(false)

  // Create Skill form state (enforces ^[a-z0-9_-]{1,128}$, trigger <= 512 B, non-empty body)
  const [showCreateSkill, setShowCreateSkill] = useState(false)
  const [skillName, setSkillName] = useState('')
  const [skillTrigger, setSkillTrigger] = useState('')
  const [skillScopeValue, setSkillScopeValue] = useState('global')
  const [skillBody, setSkillBody] = useState('')
  const [skillCreating, setSkillCreating] = useState(false)
  const [localCreateSkillError, setLocalCreateSkillError] = useState<string | null>(null)
  const [confirmDeleteSkillKey, setConfirmDeleteSkillKey] = useState<string | null>(null)
  const [deletingSkillKey, setDeletingSkillKey] = useState<string | null>(null)
  const [skillDeleteErrorByKey, setSkillDeleteErrorByKey] = useState<Record<string, string | null>>({})
  const skillBodyRef = useRef<HTMLTextAreaElement | null>(null)

  useEffect(() => {
    if (mode === 'connectors') void refreshConnectors()
    if (mode === 'mcp') void refreshMcpServers(null)
    if (mode === 'skills') {
      void refreshSkills(null, null)
      void refreshSlashCommands(null, null)
    }
  }, [mode, refreshConnectors, refreshMcpServers, refreshSkills, refreshSlashCommands])

  const handleAddMcp = async () => {
    if (!mcpName.trim()) return
    const transport =
      mcpTransportKind === 'stdio'
        ? {
            kind: 'stdio' as const,
            command: mcpCommand.trim(),
            args: mcpArgs.trim() ? mcpArgs.trim().split(/\s+/) : [],
            env_keys: mcpEnvKeys
              .split(',')
              .map((k) => k.trim())
              .filter(Boolean),
          }
        : {
            kind: 'streamable_http' as const,
            endpoint_url: mcpEndpoint.trim(),
          }
    setMcpAdding(true)
    try {
      const added = await addMcpServer({ name: mcpName.trim(), transport })
      if (added) {
        setShowAddMcp(false)
        setMcpName('')
        setMcpCommand('')
        setMcpArgs('')
        setMcpEnvKeys('')
        setMcpEndpoint('')
      }
    } finally {
      setMcpAdding(false)
    }
  }

  const handleCreateSkill = async () => {
    setLocalCreateSkillError(null)
    clearSkillCreateError()
    const validationErrKey = validateSkillDraftInput({
      name: skillName,
      trigger_description: skillTrigger,
      body_markdown: skillBody,
    })
    if (validationErrKey) {
      setLocalCreateSkillError(t(validationErrKey))
      return
    }
    setSkillCreating(true)
    const scope: SkillScope = skillScopeValue.startsWith('ws:')
      ? { kind: 'workspace', workspace_scope_id: skillScopeValue.slice(3) }
      : { kind: 'global' }
    try {
      const created = await createSkill({
        name: skillName,
        trigger_description: skillTrigger,
        scope,
        body_markdown: skillBody,
      })
      if (created) {
        setShowCreateSkill(false)
        setSkillName('')
        setSkillTrigger('')
        setSkillScopeValue('global')
        setSkillBody('')
        setLocalCreateSkillError(null)
      }
    } finally {
      setSkillCreating(false)
    }
  }

  if (mode === 'mcp') {
    return (
      <div className="flex min-w-0 flex-col gap-3" data-slot="settings-mcp-tab">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Plug className="size-4 text-ink-2" />
            <h3 className="text-[13px] font-semibold text-ink">
              {t('settings.mcpTitle', { count: mcpServers.length })}
            </h3>
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              size="xs"
              variant="default"
              data-mcp-ecosystem-import-btn
              onClick={() => setEcosystemImportOpen(true)}
            >
              <Download className="size-3" />
              <span className="truncate">{t('ecosystem.importTriggerBtn')}</span>
            </Button>
            <Button
              size="xs"
              variant="default"
              data-mcp-open-add-btn
              onClick={() => setShowAddMcp((v) => !v)}
            >
              <Plus className="size-3" />
              {t('mcp.addServerBtn')}
            </Button>
            <Button size="xs" variant="ghost" data-mcp-refresh-btn onClick={() => void refreshMcpServers(null)}>
              <RefreshCw className="size-3" />
              {t('common.refresh')}
            </Button>
          </div>
        </div>

        {showAddMcp && (
          <div
            data-slot="mcp-add-form"
            className="flex flex-col gap-2 rounded-[var(--r-card)] bg-inset p-3 ring-1 ring-line"
          >
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <Input
                value={mcpName}
                onChange={(e) => setMcpName(e.target.value)}
                placeholder={t('mcp.namePlaceholder')}
                aria-label={t('mcp.namePlaceholder')}
                data-mcp-name-input
                className="h-8 text-[12px]"
              />
              <StyledSelect
                aria-label={t('mcp.transportLabel')}
                size="sm"
                value={mcpTransportKind}
                onValueChange={(v) => setMcpTransportKind(v as 'stdio' | 'streamable_http')}
                options={[
                  { value: 'stdio', label: 'stdio' },
                  { value: 'streamable_http', label: 'streamable_http' },
                ]}
              />
            </div>
            {mcpTransportKind === 'stdio' ? (
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                <Input
                  value={mcpCommand}
                  onChange={(e) => setMcpCommand(e.target.value)}
                  placeholder={t('mcp.commandPlaceholder')}
                  aria-label={t('mcp.commandPlaceholder')}
                  data-mcp-command-input
                  className="h-8 font-mono text-[12px]"
                />
                <Input
                  value={mcpArgs}
                  onChange={(e) => setMcpArgs(e.target.value)}
                  placeholder={t('mcp.argsPlaceholder')}
                  aria-label={t('mcp.argsPlaceholder')}
                  data-mcp-args-input
                  className="h-8 font-mono text-[12px]"
                />
                <Input
                  value={mcpEnvKeys}
                  onChange={(e) => setMcpEnvKeys(e.target.value)}
                  placeholder={t('mcp.envKeysPlaceholder')}
                  aria-label={t('mcp.envKeysPlaceholder')}
                  data-mcp-envkeys-input
                  className="h-8 font-mono text-[12px]"
                />
              </div>
            ) : (
              <Input
                value={mcpEndpoint}
                onChange={(e) => setMcpEndpoint(e.target.value)}
                placeholder={t('mcp.endpointPlaceholder')}
                aria-label={t('mcp.endpointPlaceholder')}
                data-mcp-endpoint-input
                className="h-8 font-mono text-[12px]"
              />
            )}
            <div className="flex justify-end gap-1.5">
              <Button size="xs" variant="ghost" onClick={() => setShowAddMcp(false)}>
                {t('common.cancel')}
              </Button>
              <Button
                size="xs"
                variant="primary"
                loading={mcpAdding}
                disabled={
                  !mcpName.trim() ||
                  (mcpTransportKind === 'stdio' ? !mcpCommand.trim() : !mcpEndpoint.trim())
                }
                data-mcp-submit-add-btn
                onClick={() => void handleAddMcp()}
              >
                {t('mcp.addServerBtn')}
              </Button>
            </div>
          </div>
        )}

        {mcpServers.length === 0 ? (
          <div className="rounded-[var(--r-card)] bg-inset px-3 py-5 text-center text-[12px] text-ink-3">
            {t('settings.mcpEmpty')}
          </div>
        ) : (
          <div className="flex flex-col gap-2" data-slot="mcp-server-grid">
            {mcpServers.map((srv) => {
              const st = mcpStateMeta(srv.state, t)
              const busy = mcpControllingId === srv.server_id
              const idleSecs =
                srv.scale_to_zero_remaining_ms != null
                  ? Math.max(0, Math.ceil(srv.scale_to_zero_remaining_ms / 1000))
                  : null
              return (
                <div
                  key={srv.server_id}
                  data-mcp-server-card={srv.server_id}
                  data-mcp-state={srv.state.kind}
                  className="flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-2">
                      <ProviderIcon iconKey="mcp" size={20} />
                      <span className="truncate text-[13px] font-medium text-ink">{srv.name}</span>
                    </div>
                    <Badge variant="neutral" data-mcp-status-badge={srv.state.kind}>
                      <Dot tone={st.dot} pulse={srv.state.kind === 'starting' || srv.state.kind === 'draining'} />
                      {st.label}
                    </Badge>
                  </div>
                  <div className="flex flex-wrap items-center gap-2 text-[11.5px] text-ink-2">
                    <Badge variant="line" data-mcp-tool-count>
                      {srv.cached_tool_count === 1
                        ? t('mcp.cachedToolsOne', { count: srv.cached_tool_count })
                        : t('mcp.cachedTools', { count: srv.cached_tool_count })}
                    </Badge>
                    <McpLazySearchBadge
                      serverId={srv.server_id}
                      lazySearchActive={srv.lazy_search_active}
                      exposedSchemaBytes={srv.exposed_schema_bytes}
                    />
                    <span className="font-mono tabular-nums" data-mcp-rss>
                      {t('mcp.rssMemory', {
                        used: formatBytes(srv.observed_rss_bytes),
                        max: formatBytes(srv.max_rss_bytes),
                      })}
                    </span>
                    {idleSecs != null && (
                      <span className="font-mono text-ink-3 tabular-nums" data-mcp-idle-countdown>
                        {t('mcp.idleCountdown', { seconds: idleSecs })}
                      </span>
                    )}
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Button
                      size="xs"
                      variant={srv.state.kind === 'dormant' || srv.state.kind === 'tripped' ? 'primary' : 'default'}
                      loading={busy}
                      disabled={busy || srv.state.kind === 'warm' || srv.state.kind === 'starting'}
                      data-mcp-start-btn={srv.server_id}
                      onClick={() => void controlMcpServer(srv.server_id, { kind: 'wake' })}
                    >
                      {t('mcp.actionStart')}
                    </Button>
                    <Button
                      size="xs"
                      variant="default"
                      loading={busy}
                      disabled={busy || (!srv.enabled && srv.state.kind === 'dormant')}
                      data-mcp-stop-btn={srv.server_id}
                      onClick={() => void controlMcpServer(srv.server_id, { kind: 'disable' })}
                    >
                      {t('mcp.actionStop')}
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      loading={busy}
                      disabled={busy || srv.state.kind === 'dormant'}
                      data-mcp-reclaim-btn={srv.server_id}
                      onClick={() => void controlMcpServer(srv.server_id, { kind: 'reclaim' })}
                    >
                      {t('mcp.actionReclaim')}
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      className="ml-auto text-red-ink"
                      data-mcp-remove-btn={srv.server_id}
                      onClick={() => void removeMcpServer(srv.server_id)}
                    >
                      <Trash2 className="size-3" />
                      {t('common.delete')}
                    </Button>
                  </div>
                </div>
              )
            })}
          </div>
        )}

        <ExternalMcpSection />
        <UserHooksSection />
      </div>
    )
  }

  if (mode === 'skills') {
    const manifests = skillManifests
    const hasWorkspaceSkills = manifests.some((sk) => sk.scope.kind === 'workspace')
    return (
      <div className="flex min-w-0 flex-col gap-3" data-slot="settings-skills-tab">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Sparkles className="size-4 text-ink-2" />
            <h3 className="text-[13px] font-semibold text-ink">
              {t('settings.skillsTitle', { count: manifests.length })}
            </h3>
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              size="xs"
              variant="default"
              data-skills-ecosystem-import-btn
              onClick={() => setEcosystemImportOpen(true)}
            >
              <Download className="size-3" />
              <span className="truncate">{t('ecosystem.importTriggerBtn')}</span>
            </Button>
            <Button
              size="xs"
              variant="default"
              data-skills-open-create-btn
              onClick={() => {
                setLocalCreateSkillError(null)
                clearSkillCreateError()
                setShowCreateSkill((v) => !v)
              }}
            >
              <Plus className="size-3" />
              {t('skills.createBtn')}
            </Button>
            <Button size="xs" variant="ghost" onClick={() => void refreshSkills(null, null)}>
              <RefreshCw className="size-3" />
              {t('common.refresh')}
            </Button>
          </div>
        </div>

        {showCreateSkill && (
          <div
            data-slot="skill-create-form"
            className="flex flex-col gap-2 rounded-[var(--r-card)] bg-inset p-3 ring-1 ring-line"
          >
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
              <Input
                value={skillName}
                onChange={(e) => {
                  setSkillName(e.target.value)
                  if (localCreateSkillError) setLocalCreateSkillError(null)
                  if (skillCreateError) clearSkillCreateError()
                }}
                placeholder={t('skills.namePlaceholder')}
                aria-label={t('skills.namePlaceholder')}
                data-skill-name-input
                className="h-8 font-mono text-[12px]"
              />
              <Input
                value={skillTrigger}
                onChange={(e) => {
                  setSkillTrigger(e.target.value)
                  if (localCreateSkillError) setLocalCreateSkillError(null)
                  if (skillCreateError) clearSkillCreateError()
                }}
                placeholder={t('skills.triggerPlaceholder')}
                aria-label={t('skills.triggerPlaceholder')}
                data-skill-trigger-input
                className="h-8 text-[12px]"
              />
              <StyledSelect
                aria-label={t('skills.scopeSelectLabel')}
                data-skill-scope-select
                size="sm"
                value={skillScopeValue}
                onValueChange={setSkillScopeValue}
                options={[
                  { value: 'global', label: t('skills.scopeGlobal') },
                  ...boundWorkspaces.map((ws) => ({
                    value: `ws:${ws.scope_id}`,
                    label: `${t('skills.scopeWorkspace')}: ${readableWorkspaceName(ws, ws.scope_id)}`,
                  })),
                ]}
              />
            </div>
            <p data-create-skill-hint className="text-[11px] text-ink-3">
              {t('skills.createFormatHint')}
            </p>
            <div className="relative">
              <Textarea
                ref={skillBodyRef}
                rows={3}
                value={skillBody}
                onChange={(e) => {
                  setSkillBody(e.target.value)
                  if (localCreateSkillError) setLocalCreateSkillError(null)
                  if (skillCreateError) clearSkillCreateError()
                }}
                placeholder={t('skills.bodyPlaceholder')}
                aria-label={t('skills.bodyPlaceholder')}
                data-skill-body-input
                className="pb-8 font-mono text-[12px]"
              />
              <VoiceDictationControl
                id="custom-slash-skill-body"
                variant="compact-inline"
                value={skillBody}
                onChange={(next) => {
                  setSkillBody(next)
                  if (localCreateSkillError) setLocalCreateSkillError(null)
                  if (skillCreateError) clearSkillCreateError()
                }}
                inputRef={skillBodyRef}
              />
            </div>
            {(localCreateSkillError ?? skillCreateError) && (
              <p
                role="alert"
                data-create-skill-error
                className="rounded-[var(--r-sm)] bg-surface px-2.5 py-1.5 text-[11.5px] text-red-ink ring-1 ring-line"
              >
                {localCreateSkillError ?? skillCreateError}
              </p>
            )}
            <div className="flex justify-end gap-1.5">
              <Button
                size="xs"
                variant="ghost"
                onClick={() => {
                  setLocalCreateSkillError(null)
                  clearSkillCreateError()
                  setShowCreateSkill(false)
                }}
              >
                {t('common.cancel')}
              </Button>
              <Button
                size="xs"
                variant="primary"
                loading={skillCreating}
                disabled={!skillName.trim() || !skillBody.trim()}
                data-skill-submit-create-btn
                onClick={() => void handleCreateSkill()}
              >
                {t('skills.createBtn')}
              </Button>
            </div>
          </div>
        )}

        <div data-slot="skills-catalog-card" className="flex flex-col gap-2">
          {manifests.length === 0 ? (
            <div className="rounded-[var(--r-card)] bg-inset px-3 py-5 text-center text-[12px] text-ink-3">
              {t('settings.skillsEmpty')}
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2" data-slot="skills-catalog-list">
              {manifests.map((sk) => {
                const skillKey = `${sk.scope.kind}:${sk.scope.kind === 'workspace' ? sk.scope.workspace_scope_id : sk.scope.kind === 'bot' ? sk.scope.bot_id : 'global'}:${sk.name}`
                const isConfirming = confirmDeleteSkillKey === skillKey
                const isDeleting = deletingSkillKey === skillKey
                const deleteErr = skillDeleteErrorByKey[skillKey]
                return (
                  <div
                    key={`${skillKey}:${sk.content_digest}`}
                    data-skill-manifest={sk.name}
                    className="flex flex-col gap-1.5 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate font-mono text-[12.5px] font-medium text-ink">{sk.name}</span>
                      <div className="flex shrink-0 items-center gap-1">
                        {sk.slash_command && <Badge variant="neutral">{sk.slash_command.command}</Badge>}
                        <Badge variant="line">{skillScopeLabel(sk.scope, t)}</Badge>
                      </div>
                    </div>
                    <p className="line-clamp-2 text-[11.5px] text-ink-2">{sk.trigger_description}</p>
                    {deleteErr && (
                      <p role="alert" data-skill-delete-error={sk.name} className="text-[11px] text-red-ink">
                        {deleteErr}
                      </p>
                    )}
                    <div className="mt-auto flex items-center justify-end gap-1.5 pt-1">
                      {isConfirming ? (
                        <>
                          <Button
                            size="xs"
                            variant="ghost"
                            disabled={isDeleting}
                            data-skill-delete-cancel={sk.name}
                            onClick={() => setConfirmDeleteSkillKey(null)}
                          >
                            {t('common.cancel')}
                          </Button>
                          <Button
                            size="xs"
                            variant="danger"
                            loading={isDeleting}
                            data-skill-delete-confirm={sk.name}
                            onClick={async () => {
                              setDeletingSkillKey(skillKey)
                              setSkillDeleteErrorByKey((prev) => ({ ...prev, [skillKey]: null }))
                              try {
                                const outcome = await deleteSkill(sk.name, sk.scope)
                                if (outcome === 'deleted') {
                                  setConfirmDeleteSkillKey(null)
                                } else if (outcome === 'conflict') {
                                  setConfirmDeleteSkillKey(null)
                                  setSkillDeleteErrorByKey((prev) => ({
                                    ...prev,
                                    [skillKey]: t('skills.deleteConflictBound', { name: sk.name }),
                                  }))
                                } else if (outcome === 'not_found') {
                                  setConfirmDeleteSkillKey(null)
                                  setSkillDeleteErrorByKey((prev) => ({
                                    ...prev,
                                    [skillKey]: t('skills.deleteNotFound', { name: sk.name }),
                                  }))
                                }
                              } finally {
                                setDeletingSkillKey(null)
                              }
                            }}
                          >
                            <Trash2 className="size-3" />
                            {t('skills.confirmDeleteBtn')}
                          </Button>
                        </>
                      ) : (
                        <Button
                          size="xs"
                          variant="ghost"
                          className="text-red-ink"
                          disabled={isDeleting}
                          data-skill-delete-btn={sk.name}
                          onClick={() => {
                            setSkillDeleteErrorByKey((prev) => ({ ...prev, [skillKey]: null }))
                            setConfirmDeleteSkillKey(skillKey)
                          }}
                        >
                          <Trash2 className="size-3" />
                          {t('common.delete')}
                        </Button>
                      )}
                    </div>
                  </div>
                )
              })}
            </div>
          )}
          {(manifests.length === 0 || !hasWorkspaceSkills) && (
            <p data-skills-workspace-rebind-hint className="text-[11.5px] text-ink-3">
              {t('skills.workspaceReselectHint')}
            </p>
          )}
        </div>

        {/* Secondary section: Discovered Custom Slash Commands (W34A-UX §3.1) */}
        <div
          data-slot="skills-custom-slash-section"
          className="mt-2 flex flex-col gap-2 border-t border-line-soft pt-3"
        >
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5">
              <Terminal className="size-3.5 text-ink-2" aria-hidden="true" />
              <h4 className="text-[12.5px] font-semibold text-ink">{t('slash.skillsSectionTitle')}</h4>
            </div>
            <span className="text-[11px] text-ink-3">{t('slash.skillsSectionHint')}</span>
          </div>
          {slashCommands.filter((c) => c.source !== 'builtin').length === 0 ? (
            <div className="rounded-[var(--r-sm)] bg-inset px-3 py-3 text-[11.5px] text-ink-3">
              {t('slash.skillsSectionEmpty')}
            </div>
          ) : (
            <div className="divide-y divide-line-soft overflow-hidden rounded-[var(--r-sm)] bg-inset ring-1 ring-line-soft">
              {slashCommands
                .filter((c) => c.source !== 'builtin')
                .map((cmd) => (
                  <div
                    key={`${cmd.source}:${cmd.command}:${cmd.content_digest}`}
                    data-skills-slash-row={cmd.command}
                    className="flex items-center justify-between gap-2 px-3 py-2 text-[12px]"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5 font-mono">
                        <span className="font-medium text-ink">{cmd.command}</span>
                        {cmd.argument_hint && (
                          <span className="truncate text-[11px] text-ink-3">{cmd.argument_hint}</span>
                        )}
                      </div>
                      <div className="truncate text-[11px] text-ink-2" title={cmd.description}>
                        {cmd.description}
                      </div>
                    </div>
                    <Badge variant="neutral" className="shrink-0">
                      {cmd.source === 'workspace_command'
                        ? t('slash.sourceProject')
                        : cmd.source === 'skill'
                          ? t('slash.sourceSkill')
                          : t('slash.sourceGlobal')}
                    </Badge>
                  </div>
                ))}
            </div>
          )}
        </div>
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
                {item.kind === 'github' && isConnected && existing ? (
                  <span className="relative inline-flex shrink-0" data-connector-github-avatar>
                    <GitHubAvatar
                      size={28}
                      avatarHash={existing.avatar_hash}
                      handle={existing.account_display}
                      title={existing.account_display ?? existing.display_name}
                    />
                    <span
                      aria-hidden="true"
                      className="pointer-events-none absolute -right-0.5 -bottom-0.5 inline-flex size-3.5 items-center justify-center overflow-hidden rounded-full bg-surface ring-1 ring-line-soft"
                    >
                      <ProviderIcon iconKey="github" size={14} />
                    </span>
                  </span>
                ) : (
                  <ProviderIcon iconKey={existing?.brand_key ?? item.brandKey} size={24} />
                )}
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5">
                    <span className="truncate text-[12.5px] font-medium text-ink">
                      {existing?.display_name ?? item.label}
                    </span>
                    {existing && (
                      <Badge variant="neutral">
                        <Dot tone={connectorDotTone(existing.status)} />
                        {existing.status}
                      </Badge>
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
