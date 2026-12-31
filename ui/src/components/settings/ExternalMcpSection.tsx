// P1-3 External MCP Servers, OAuth 2.1 & Workspace `.mcp.json` Approvals Section.
// Security boundaries:
// - ZERO plaintext OAuth tokens, client secrets, or raw credentials in state, DOM, or inputs.
// - Stdio servers use redacted `SecretRef` handles ONLY and NEVER display OAuth 2.1 controls.
// - Remote HTTP servers validate clean HTTPS URLs (no query tokens/userinfo) and initiate
//   OAuth 2.1 exclusively via `hex_mcp_oauth_start` (`startExternalMcpOAuth`).
// - Workspace `.mcp.json` approvals are fail-closed with `(dev, ino, sha256)` digest pinning.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  Check,
  Globe,
  KeyRound,
  LogIn,
  LogOut,
  Pencil,
  Plus,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  Trash2,
  X,
} from 'lucide-react'
import {
  containsPlaintextCredential,
  type McpOAuthStatus,
  type McpProtocolEra,
  type McpServerConfig,
  type McpServerDraftInput,
  type McpTransportKind,
  type SecretRefScheme,
  type WorkspaceConfigApprovalStatus,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'
import { Dot } from '@/components/ui/dot'
import { Field, Input } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { Switch } from '@/components/ui/switch'

function validateHttpsEndpoint(raw: string): boolean {
  try {
    const u = new URL(raw.trim())
    if (u.protocol !== 'https:') return false
    if (u.username || u.password || u.search || u.hash) return false
    if (!u.hostname || u.hostname.endsWith('.')) return false
    return !containsPlaintextCredential(raw)
  } catch {
    return false
  }
}

function protocolEraLabel(era: McpProtocolEra | undefined, t: (k: string) => string): string {
  if (era === 'era20260728') return t('externalMcp.era20260728')
  if (era === 'era20251125') return t('externalMcp.era20251125')
  return t('externalMcp.eraAuto')
}

function oauthStatusBadgeMeta(
  status: McpOAuthStatus | undefined,
  t: (k: string) => string,
): { tone: 'on' | 'warn' | 'err' | 'off' | 'info'; label: string } {
  const kind = status?.kind ?? 'not_required'
  switch (kind) {
    case 'authorized':
      return { tone: 'on', label: t('externalMcp.oauthStatus.authorized') }
    case 'pending_browser':
      return { tone: 'info', label: t('externalMcp.oauthStatus.pendingBrowser') }
    case 'step_up_required':
      return { tone: 'warn', label: t('externalMcp.oauthStatus.stepUpRequired') }
    case 'revoked':
      return { tone: 'off', label: t('externalMcp.oauthStatus.revoked') }
    case 'error':
      return { tone: 'err', label: t('externalMcp.oauthStatus.error') }
    case 'not_required':
    default:
      return { tone: 'off', label: t('externalMcp.oauthStatus.notRequired') }
  }
}

function approvalStatusMeta(
  status: WorkspaceConfigApprovalStatus | undefined,
  t: (k: string) => string,
): { tone: 'on' | 'warn' | 'err' | 'off'; label: string } {
  switch (status ?? 'pending_approval') {
    case 'approved':
      return { tone: 'on', label: t('externalMcp.approvalStatus.approved') }
    case 'stale_digest':
      return { tone: 'err', label: t('externalMcp.approvalStatus.staleDigest') }
    case 'rejected':
      return { tone: 'off', label: t('externalMcp.approvalStatus.rejected') }
    case 'pending_approval':
    default:
      return { tone: 'warn', label: t('externalMcp.approvalStatus.pending') }
  }
}

interface FormDraft {
  serverId: string | null
  workspaceScopeId: string | null
  displayName: string
  transportKind: McpTransportKind
  endpointOrCmd: string
  argsText: string
  envKeysText: string
  protocolEra: McpProtocolEra
  secretRefEnabled: boolean
  secretRefScheme: SecretRefScheme
  secretRefLabel: string
  secretRefHandleId: string
  enabled: boolean
}

const EMPTY_FORM: FormDraft = {
  serverId: null,
  workspaceScopeId: null,
  displayName: '',
  transportKind: 'streamable_http',
  endpointOrCmd: '',
  argsText: '',
  envKeysText: '',
  protocolEra: 'auto',
  secretRefEnabled: false,
  secretRefScheme: 'keychain',
  secretRefLabel: '',
  secretRefHandleId: '',
  enabled: true,
}

function formFromServer(srv: McpServerConfig): FormDraft {
  return {
    serverId: srv.server_id,
    workspaceScopeId: srv.workspace_scope_id ?? null,
    displayName: srv.display_name,
    transportKind: srv.transport_kind,
    endpointOrCmd: srv.endpoint_or_cmd,
    argsText: (srv.args ?? []).join(' '),
    envKeysText: (srv.env_keys ?? []).join(', '),
    protocolEra: srv.protocol_era ?? 'auto',
    secretRefEnabled: Boolean(srv.oauth_secret_ref),
    secretRefScheme: srv.oauth_secret_ref?.scheme ?? 'keychain',
    secretRefLabel: srv.oauth_secret_ref?.redacted_label ?? '',
    secretRefHandleId: srv.oauth_secret_ref?.credential_handle_id ?? '',
    enabled: srv.enabled ?? true,
  }
}

export function ExternalMcpSection() {
  const { t } = useTranslation()
  const servers = useAppStore((s) => s.externalMcpServers)
  const approvals = useAppStore((s) => s.mcpWorkspaceApprovals)
  const loading = useAppStore((s) => s.externalMcpLoading)
  const error = useAppStore((s) => s.externalMcpError)
  const busyByKey = useAppStore((s) => s.externalMcpBusyByKey)
  const noticeByServer = useAppStore((s) => s.mcpOAuthNoticeByServer)

  const refreshExternalMcpServers = useAppStore((s) => s.refreshExternalMcpServers)
  const upsertExternalMcpServer = useAppStore((s) => s.upsertExternalMcpServer)
  const deleteExternalMcpServer = useAppStore((s) => s.deleteExternalMcpServer)
  const startExternalMcpOAuth = useAppStore((s) => s.startExternalMcpOAuth)
  const revokeExternalMcpOAuth = useAppStore((s) => s.revokeExternalMcpOAuth)
  const approveWorkspaceMcpConfig = useAppStore((s) => s.approveWorkspaceMcpConfig)
  const rejectWorkspaceMcpConfig = useAppStore((s) => s.rejectWorkspaceMcpConfig)

  const [formOpen, setFormOpen] = useState(false)
  const [form, setForm] = useState<FormDraft>(EMPTY_FORM)
  const [formValidationError, setFormValidationError] = useState<string | null>(null)
  const [deleteTarget, setDeleteTarget] = useState<McpServerConfig | null>(null)

  useEffect(() => {
    void refreshExternalMcpServers(null)
  }, [refreshExternalMcpServers])

  const openCreate = () => {
    setForm(EMPTY_FORM)
    setFormValidationError(null)
    setFormOpen(true)
  }

  const openEdit = (srv: McpServerConfig) => {
    setForm(formFromServer(srv))
    setFormValidationError(null)
    setFormOpen(true)
  }

  const handleSave = async () => {
    const name = form.displayName.trim()
    const endpointOrCmd = form.endpointOrCmd.trim()
    if (!name) {
      setFormValidationError(t('externalMcp.validationNameRequired'))
      return
    }
    if (form.transportKind === 'streamable_http') {
      if (!validateHttpsEndpoint(endpointOrCmd)) {
        setFormValidationError(t('externalMcp.validationHttpsRequired'))
        return
      }
    } else if (!endpointOrCmd) {
      setFormValidationError(t('externalMcp.validationCommandRequired'))
      return
    }
    const envKeys = form.envKeysText
      .split(',')
      .map((k) => k.trim())
      .filter(Boolean)
    if (envKeys.some((k) => k.includes('='))) {
      setFormValidationError(t('externalMcp.validationEnvKeyNamesOnly'))
      return
    }
    if (form.secretRefEnabled) {
      const trimmedLabel = form.secretRefLabel.trim()
      if (!trimmedLabel) {
        setFormValidationError(t('externalMcp.validationSecretRefLabelRequired'))
        return
      }
      if (containsPlaintextCredential(trimmedLabel)) {
        setFormValidationError(t('externalMcp.validationSecretRefNoPlaintext'))
        return
      }
    }

    setFormValidationError(null)
    const draft: McpServerDraftInput = {
      server_id: form.serverId,
      display_name: name,
      transport_kind: form.transportKind,
      endpoint_or_cmd: endpointOrCmd,
      args:
        form.transportKind === 'stdio' && form.argsText.trim()
          ? form.argsText.trim().split(/\s+/)
          : [],
      env_keys: envKeys,
      oauth_secret_ref: form.secretRefEnabled
        ? {
            scheme: form.secretRefScheme,
            redacted_label: form.secretRefLabel.trim(),
            credential_handle_id: form.secretRefHandleId.trim() || null,
          }
        : null,
      protocol_era: form.transportKind === 'streamable_http' ? form.protocolEra : 'auto',
      workspace_scope_id: form.workspaceScopeId,
      enabled: form.enabled,
    }
    const saved = await upsertExternalMcpServer(draft)
    if (saved) {
      setFormOpen(false)
      setForm(EMPTY_FORM)
    }
  }

  const handleToggleEnabled = async (srv: McpServerConfig, nextEnabled: boolean) => {
    await upsertExternalMcpServer({
      server_id: srv.server_id,
      display_name: srv.display_name,
      transport_kind: srv.transport_kind,
      endpoint_or_cmd: srv.endpoint_or_cmd,
      args: srv.args ?? [],
      env_keys: srv.env_keys ?? [],
      oauth_secret_ref: srv.oauth_secret_ref ?? null,
      protocol_era: srv.protocol_era ?? 'auto',
      workspace_scope_id: srv.workspace_scope_id ?? null,
      enabled: nextEnabled,
    })
  }

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return
    const ok = await deleteExternalMcpServer(deleteTarget.server_id)
    if (ok) setDeleteTarget(null)
  }

  const saveBusy = Boolean(busyByKey[form.serverId ? `server:${form.serverId}` : 'server:__new__'])

  return (
    <section
      data-slot="external-mcp-section"
      aria-label={t('externalMcp.title')}
      className="mt-3 flex min-w-0 flex-col gap-3 border-t border-line-soft pt-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <Globe className="size-4 text-ink-2" aria-hidden="true" />
            <h4 className="text-[13px] font-semibold text-ink">
              {t('externalMcp.titleCount', { count: servers.length })}
            </h4>
          </div>
          <p className="mt-0.5 text-[11.5px] text-ink-3">{t('externalMcp.subtitle')}</p>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          <Button size="xs" variant="default" data-ext-mcp-add-btn onClick={openCreate}>
            <Plus className="size-3" />
            {t('externalMcp.addBtn')}
          </Button>
          <Button
            size="xs"
            variant="ghost"
            loading={loading}
            data-ext-mcp-refresh-btn
            onClick={() => void refreshExternalMcpServers(null)}
          >
            <RefreshCw className="size-3" />
            {t('common.refresh')}
          </Button>
        </div>
      </div>

      {error && (
        <div
          role="alert"
          data-ext-mcp-error
          className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-red-ink ring-1 ring-line"
        >
          {formatProtocolErrorMessage(error)}
        </div>
      )}

      {formOpen && (
        <div
          data-slot="external-mcp-form"
          className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-inset p-3 ring-1 ring-line"
        >
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <Field label={t('externalMcp.nameLabel')}>
              <Input
                value={form.displayName}
                onChange={(e) => setForm((f) => ({ ...f, displayName: e.target.value }))}
                placeholder={t('externalMcp.namePlaceholder')}
                aria-label={t('externalMcp.nameLabel')}
                data-ext-mcp-name-input
                className="h-8 text-[12px]"
              />
            </Field>
            <Field label={t('externalMcp.transportLabel')}>
              <StyledSelect
                aria-label={t('externalMcp.transportLabel')}
                size="sm"
                value={form.transportKind}
                onValueChange={(v) =>
                  setForm((f) => ({
                    ...f,
                    transportKind: v as McpTransportKind,
                    endpointOrCmd: '',
                  }))
                }
                options={[
                  { value: 'streamable_http', label: t('externalMcp.transportRemoteHttp') },
                  { value: 'stdio', label: t('externalMcp.transportStdio') },
                ]}
              />
            </Field>
          </div>

          {form.transportKind === 'streamable_http' ? (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
              <div className="sm:col-span-2">
                <Field label={t('externalMcp.endpointLabel')}>
                  <Input
                    value={form.endpointOrCmd}
                    onChange={(e) => setForm((f) => ({ ...f, endpointOrCmd: e.target.value }))}
                    placeholder={t('externalMcp.endpointPlaceholder')}
                    aria-label={t('externalMcp.endpointLabel')}
                    data-ext-mcp-endpoint-input
                    className="h-8 font-mono text-[12px]"
                  />
                </Field>
              </div>
              <Field label={t('externalMcp.protocolEraLabel')}>
                <StyledSelect
                  aria-label={t('externalMcp.protocolEraLabel')}
                  size="sm"
                  value={form.protocolEra}
                  onValueChange={(v) => setForm((f) => ({ ...f, protocolEra: v as McpProtocolEra }))}
                  options={[
                    { value: 'auto', label: t('externalMcp.eraAuto') },
                    { value: 'era20260728', label: t('externalMcp.era20260728') },
                    { value: 'era20251125', label: t('externalMcp.era20251125') },
                  ]}
                />
              </Field>
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
              <Field label={t('externalMcp.commandLabel')}>
                <Input
                  value={form.endpointOrCmd}
                  onChange={(e) => setForm((f) => ({ ...f, endpointOrCmd: e.target.value }))}
                  placeholder={t('externalMcp.commandPlaceholder')}
                  aria-label={t('externalMcp.commandLabel')}
                  data-ext-mcp-command-input
                  className="h-8 font-mono text-[12px]"
                />
              </Field>
              <Field label={t('externalMcp.argsLabel')}>
                <Input
                  value={form.argsText}
                  onChange={(e) => setForm((f) => ({ ...f, argsText: e.target.value }))}
                  placeholder={t('externalMcp.argsPlaceholder')}
                  aria-label={t('externalMcp.argsLabel')}
                  data-ext-mcp-args-input
                  className="h-8 font-mono text-[12px]"
                />
              </Field>
              <Field label={t('externalMcp.envKeysLabel')}>
                <Input
                  value={form.envKeysText}
                  onChange={(e) => setForm((f) => ({ ...f, envKeysText: e.target.value }))}
                  placeholder={t('externalMcp.envKeysPlaceholder')}
                  aria-label={t('externalMcp.envKeysLabel')}
                  data-ext-mcp-envkeys-input
                  className="h-8 font-mono text-[12px]"
                />
              </Field>
            </div>
          )}

          {/* Optional redacted SecretRef handle (ZERO plaintext secrets) */}
          <div className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-surface p-2.5 ring-1 ring-line-soft">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 text-[12px] font-medium text-ink">
                <KeyRound className="size-3.5 text-ink-2" aria-hidden="true" />
                <span>{t('externalMcp.secretRefToggleLabel')}</span>
              </div>
              <Switch
                checked={form.secretRefEnabled}
                onCheckedChange={(checked) => setForm((f) => ({ ...f, secretRefEnabled: checked }))}
                aria-label={t('externalMcp.secretRefToggleLabel')}
                data-ext-mcp-secretref-switch
              />
            </div>
            {form.secretRefEnabled && (
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                <Field label={t('externalMcp.secretRefSchemeLabel')}>
                  <StyledSelect
                    aria-label={t('externalMcp.secretRefSchemeLabel')}
                    size="sm"
                    value={form.secretRefScheme}
                    onValueChange={(v) => setForm((f) => ({ ...f, secretRefScheme: v as SecretRefScheme }))}
                    options={[
                      { value: 'keychain', label: 'Keychain' },
                      { value: 'one_password', label: '1Password' },
                      { value: 'env_var', label: 'Env Ref' },
                    ]}
                  />
                </Field>
                <Field label={t('externalMcp.secretRefLabel')}>
                  <Input
                    value={form.secretRefLabel}
                    onChange={(e) => setForm((f) => ({ ...f, secretRefLabel: e.target.value }))}
                    placeholder={t('externalMcp.secretRefPlaceholder')}
                    aria-label={t('externalMcp.secretRefLabel')}
                    data-ext-mcp-secretref-label
                    className="h-8 font-mono text-[12px]"
                  />
                </Field>
                <Field label={t('externalMcp.secretRefHandleLabel')}>
                  <Input
                    value={form.secretRefHandleId}
                    onChange={(e) => setForm((f) => ({ ...f, secretRefHandleId: e.target.value }))}
                    placeholder={t('externalMcp.secretRefHandlePlaceholder')}
                    aria-label={t('externalMcp.secretRefHandleLabel')}
                    data-ext-mcp-secretref-handle
                    className="h-8 font-mono text-[12px]"
                  />
                </Field>
              </div>
            )}
          </div>

          {formValidationError && (
            <div role="alert" data-ext-mcp-form-error className="text-[12px] text-red-ink">
              {formValidationError}
            </div>
          )}

          <div className="flex items-center justify-between gap-2">
            <label className="flex items-center gap-2 text-[12px] text-ink-2">
              <Switch
                checked={form.enabled}
                onCheckedChange={(checked) => setForm((f) => ({ ...f, enabled: checked }))}
                aria-label={t('externalMcp.enabledLabel')}
              />
              <span>{t('externalMcp.enabledLabel')}</span>
            </label>
            <div className="flex items-center gap-1.5">
              <Button size="xs" variant="ghost" onClick={() => setFormOpen(false)}>
                {t('common.cancel')}
              </Button>
              <Button
                size="xs"
                variant="primary"
                loading={saveBusy}
                disabled={saveBusy}
                data-ext-mcp-save-btn
                onClick={() => void handleSave()}
              >
                {form.serverId ? t('common.save') : t('externalMcp.addBtn')}
              </Button>
            </div>
          </div>
        </div>
      )}

      {/* Server List */}
      {servers.length === 0 ? (
        <div className="rounded-[var(--r-card)] bg-inset px-3 py-4 text-center text-[12px] text-ink-3">
          {t('externalMcp.empty')}
        </div>
      ) : (
        <div className="flex flex-col gap-2" data-slot="external-mcp-list">
          {servers.map((srv) => {
            const isRemote = srv.transport_kind === 'streamable_http'
            const serverBusy = Boolean(busyByKey[`server:${srv.server_id}`])
            const oauthBusy = Boolean(busyByKey[`oauth:${srv.server_id}`])
            const oauthMeta = oauthStatusBadgeMeta(srv.oauth_status, t)
            const notice = noticeByServer[srv.server_id]
            const stepUpScopes =
              srv.oauth_status?.kind === 'step_up_required'
                ? srv.oauth_status.required_scopes ?? []
                : []
            const grantedScopes =
              srv.oauth_status?.kind === 'authorized'
                ? srv.oauth_status.granted_scopes ?? []
                : []

            return (
              <div
                key={srv.server_id}
                data-ext-mcp-card={srv.server_id}
                data-ext-mcp-transport={srv.transport_kind}
                className="flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex min-w-0 items-center gap-2">
                    {isRemote ? (
                      <Globe className="size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
                    ) : (
                      <Terminal className="size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
                    )}
                    <span className="truncate text-[13px] font-medium text-ink">{srv.display_name}</span>
                    <Badge variant="line">
                      {isRemote ? t('externalMcp.transportRemoteHttp') : t('externalMcp.transportStdio')}
                    </Badge>
                    {isRemote && (
                      <Badge variant="neutral" data-ext-mcp-era={srv.protocol_era ?? 'auto'}>
                        {protocolEraLabel(srv.protocol_era, t)}
                      </Badge>
                    )}
                  </div>
                  <div className="flex items-center gap-2">
                    <Switch
                      checked={Boolean(srv.enabled)}
                      loading={serverBusy}
                      disabled={serverBusy}
                      aria-label={t('externalMcp.toggleServerAria', { name: srv.display_name })}
                      data-ext-mcp-toggle={srv.server_id}
                      onCheckedChange={(checked) => void handleToggleEnabled(srv, checked)}
                    />
                    <Button
                      size="xs"
                      variant="ghost"
                      disabled={serverBusy}
                      data-ext-mcp-edit={srv.server_id}
                      onClick={() => openEdit(srv)}
                    >
                      <Pencil className="size-3" />
                      {t('common.edit')}
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      className="text-red-ink"
                      disabled={serverBusy}
                      data-ext-mcp-delete={srv.server_id}
                      onClick={() => setDeleteTarget(srv)}
                    >
                      <Trash2 className="size-3" />
                      {t('common.delete')}
                    </Button>
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2 font-mono text-[11.5px] text-ink-2">
                  <span className="min-w-0 break-all">{srv.endpoint_or_cmd}</span>
                  {srv.oauth_secret_ref && (
                    <Badge variant="line" data-ext-mcp-secret-ref={srv.server_id}>
                      <KeyRound className="size-3" />
                      {srv.oauth_secret_ref.redacted_label}
                    </Badge>
                  )}
                </div>

                {/* OAuth 2.1 Controls: STRICTLY Remote HTTP ONLY (never shown for Stdio) */}
                {isRemote && (
                  <div
                    data-ext-mcp-oauth-bar={srv.server_id}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 ring-1 ring-line-soft"
                  >
                    <div className="flex flex-wrap items-center gap-1.5 text-[11.5px]">
                      <Badge variant="neutral" data-ext-mcp-oauth-status={srv.oauth_status?.kind ?? 'not_required'}>
                        <Dot tone={oauthMeta.tone} />
                        {oauthMeta.label}
                      </Badge>
                      {grantedScopes.length > 0 && (
                        <span className="font-mono text-[11px] text-ink-3" data-ext-mcp-granted-scopes>
                          {grantedScopes.join(', ')}
                        </span>
                      )}
                      {stepUpScopes.length > 0 && (
                        <span className="font-mono text-[11px] text-orange-ink" data-ext-mcp-stepup-scopes>
                          {t('externalMcp.requiredScopes', { scopes: stepUpScopes.join(', ') })}
                        </span>
                      )}
                      {srv.oauth_status?.kind === 'error' && (
                        <span className="text-[11px] text-red-ink">{srv.oauth_status.summary}</span>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      {srv.oauth_status?.kind === 'step_up_required' ? (
                        <Button
                          size="xs"
                          variant="primary"
                          loading={oauthBusy}
                          disabled={oauthBusy}
                          data-ext-mcp-oauth-stepup={srv.server_id}
                          onClick={() => void startExternalMcpOAuth(srv.server_id, stepUpScopes)}
                        >
                          <LogIn className="size-3" />
                          {t('externalMcp.oauthStepUpBtn')}
                        </Button>
                      ) : (
                        <Button
                          size="xs"
                          variant={srv.oauth_status?.kind === 'authorized' ? 'default' : 'primary'}
                          loading={oauthBusy}
                          disabled={oauthBusy}
                          data-ext-mcp-oauth-login={srv.server_id}
                          onClick={() => void startExternalMcpOAuth(srv.server_id)}
                        >
                          <LogIn className="size-3" />
                          {srv.oauth_status?.kind === 'authorized'
                            ? t('externalMcp.oauthReconnectBtn')
                            : t('externalMcp.oauthSignInBtn')}
                        </Button>
                      )}
                      {(srv.oauth_status?.kind === 'authorized' ||
                        srv.oauth_status?.kind === 'step_up_required') && (
                        <Button
                          size="xs"
                          variant="ghost"
                          className="text-red-ink"
                          loading={oauthBusy}
                          disabled={oauthBusy}
                          data-ext-mcp-oauth-revoke={srv.server_id}
                          onClick={() => void revokeExternalMcpOAuth(srv.server_id)}
                        >
                          <LogOut className="size-3" />
                          {t('externalMcp.oauthRevokeBtn')}
                        </Button>
                      )}
                    </div>
                  </div>
                )}

                {notice && (
                  <div
                    role={notice.tone === 'err' ? 'alert' : 'status'}
                    data-ext-mcp-oauth-notice={srv.server_id}
                    data-notice-tone={notice.tone}
                    className={[
                      'text-[11.5px]',
                      notice.tone === 'err'
                        ? 'text-red-ink'
                        : notice.tone === 'ok'
                          ? 'text-green-ink'
                          : 'text-ink-2',
                    ].join(' ')}
                  >
                    {notice.text}
                  </div>
                )}
              </div>
            )
          })}
        </div>
      )}

      {/* Workspace `.mcp.json` Approvals (fail-closed digest pinning) */}
      <div
        data-slot="mcp-workspace-approvals"
        className="flex flex-col gap-2 rounded-[var(--r-card)] bg-inset p-3 ring-1 ring-line-soft"
      >
        <div className="flex items-center gap-1.5">
          <ShieldCheck className="size-3.5 text-ink-2" aria-hidden="true" />
          <h5 className="text-[12px] font-semibold text-ink">{t('externalMcp.workspaceApprovalsTitle')}</h5>
        </div>
        {approvals.length === 0 ? (
          <p className="text-[11.5px] text-ink-3">{t('externalMcp.workspaceApprovalsEmpty')}</p>
        ) : (
          <div className="flex flex-col gap-2">
            {approvals.map((item) => {
              const key = `${item.workspace_scope_id}::${item.rel_path}`
              const busy = Boolean(busyByKey[`approval:${key}`])
              const status = item.status ?? 'pending_approval'
              const meta = approvalStatusMeta(status, t)
              const isStale = status === 'stale_digest'
              return (
                <div
                  key={key}
                  data-mcp-approval-row={item.rel_path}
                  data-mcp-approval-status={status}
                  className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-surface p-2.5 ring-1 ring-line-soft"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                      <span className="font-mono text-[12px] font-medium text-ink">{item.rel_path}</span>
                      <Badge variant="neutral">
                        <Dot tone={meta.tone} />
                        {meta.label}
                      </Badge>
                    </div>
                    <div className="flex items-center gap-1.5">
                      {status !== 'approved' && (
                        <>
                          <Button
                            size="xs"
                            variant="ghost"
                            disabled={busy}
                            data-mcp-approval-reject={item.rel_path}
                            onClick={() => rejectWorkspaceMcpConfig(item.workspace_scope_id, item.rel_path)}
                          >
                            <X className="size-3" />
                            {t('externalMcp.rejectBtn')}
                          </Button>
                          <Button
                            size="xs"
                            variant="primary"
                            loading={busy}
                            disabled={busy}
                            data-mcp-approval-approve={item.rel_path}
                            onClick={() =>
                              void approveWorkspaceMcpConfig(
                                item.workspace_scope_id,
                                item.rel_path,
                                item.sha256,
                              )
                            }
                          >
                            <Check className="size-3" />
                            {t('externalMcp.approveBtn')}
                          </Button>
                        </>
                      )}
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-2 font-mono text-[11px] text-ink-3">
                    <span>{item.workspace_scope_id}</span>
                    <span title={item.sha256}>SHA-256: {item.sha256.slice(0, 12)}…</span>
                    <span>
                      dev:{item.dev} ino:{item.ino}
                    </span>
                    {item.server_names && item.server_names.length > 0 && (
                      <span>({item.server_names.join(', ')})</span>
                    )}
                  </div>
                  {isStale && (
                    <div
                      role="alert"
                      data-mcp-approval-tampered={item.rel_path}
                      className="flex items-center gap-1.5 text-[11.5px] text-red-ink"
                    >
                      <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
                      <span>{t('externalMcp.tamperedWarning')}</span>
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        )}
      </div>

      {/* Delete confirmation dialog */}
      <Dialog open={deleteTarget !== null} onOpenChange={(open) => !open && setDeleteTarget(null)}>
        <DialogContent busy={Boolean(deleteTarget && busyByKey[`server:${deleteTarget.server_id}`])}>
          <DialogHeader>
            <DialogIcon tone="err">
              <ShieldAlert className="size-4" />
            </DialogIcon>
            <DialogTitle>{t('externalMcp.deleteConfirmTitle')}</DialogTitle>
          </DialogHeader>
          <DialogDescription>
            {t('externalMcp.deleteConfirmDesc', { name: deleteTarget?.display_name ?? '' })}
          </DialogDescription>
          <DialogFooter>
            <Button size="xs" variant="ghost" onClick={() => setDeleteTarget(null)}>
              {t('common.cancel')}
            </Button>
            <Button
              size="xs"
              variant="danger"
              loading={Boolean(deleteTarget && busyByKey[`server:${deleteTarget.server_id}`])}
              data-ext-mcp-confirm-delete
              onClick={() => void handleConfirmDelete()}
            >
              {t('common.delete')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </section>
  )
}
