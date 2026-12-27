// P1-4 User Custom `PreToolUse` / `PostToolUse` Hooks & `.hexagon/hooks.json` Approvals Section.
// Security boundaries:
// - Hooks can ONLY tighten execution policy; they NEVER bypass human approval, read-only plan, or privacy shield.
// - `PreToolUse` defaults to `fail_closed` and strictly forces `run_async = false` (toggle disabled).
// - `PostToolUse` defaults to `fail_open` and permits `run_async = true`.
// - `timeout_ms` validated strictly in `100..=30_000` ms (default `5_000`).
// - Workspace `.hexagon/hooks.json` approvals are pinned by `(dev, ino, sha256)`.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  Check,
  Pencil,
  Plus,
  RefreshCw,
  Shield,
  ShieldAlert,
  ShieldCheck,
  Trash2,
  Webhook,
  X,
} from 'lucide-react'
import {
  DEFAULT_HOOK_TIMEOUT_MS,
  MAX_HOOK_TIMEOUT_MS,
  MIN_HOOK_TIMEOUT_MS,
  type UserHookEvent,
  type UserHookFailurePolicy,
  type UserToolHookSpec,
  type WorkspaceConfigApprovalStatus,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { readableWorkspaceName } from '@/lib/workspaceScope'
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

interface HookFormDraft {
  editingExistingId: string | null
  expectedDigest: string | null
  hookId: string
  scopeKind: 'user_global' | 'workspace'
  workspaceScopeId: string
  event: UserHookEvent
  toolMatcherGlob: string
  pathMatcherGlob: string
  command: string
  argsText: string
  timeoutMsText: string
  onFailure: UserHookFailurePolicy
  runAsync: boolean
  enabled: boolean
  description: string
}

const DEFAULT_HOOK_FORM: HookFormDraft = {
  editingExistingId: null,
  expectedDigest: null,
  hookId: '',
  scopeKind: 'user_global',
  workspaceScopeId: '',
  event: 'pre_tool_use',
  toolMatcherGlob: '*',
  pathMatcherGlob: '',
  command: '',
  argsText: '',
  timeoutMsText: String(DEFAULT_HOOK_TIMEOUT_MS),
  onFailure: 'fail_closed',
  runAsync: false,
  enabled: true,
  description: '',
}

function formFromHook(spec: UserToolHookSpec): HookFormDraft {
  return {
    editingExistingId: spec.hook_id,
    expectedDigest: spec.expected_digest ?? null,
    hookId: spec.hook_id,
    scopeKind: spec.scope.kind,
    workspaceScopeId: spec.scope.kind === 'workspace' ? spec.scope.workspace_scope_id : '',
    event: spec.event,
    toolMatcherGlob: spec.tool_matcher_glob,
    pathMatcherGlob: spec.path_matcher_glob ?? '',
    command: spec.command,
    argsText: (spec.args ?? []).join(' '),
    timeoutMsText: String(spec.timeout_ms ?? DEFAULT_HOOK_TIMEOUT_MS),
    onFailure: spec.on_failure,
    runAsync: spec.event === 'post_tool_use' ? Boolean(spec.run_async) : false,
    enabled: spec.enabled ?? true,
    description: spec.description ?? '',
  }
}

function approvalTone(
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

export function UserHooksSection() {
  const { t } = useTranslation()
  const hooks = useAppStore((s) => s.userHooks)
  const approvals = useAppStore((s) => s.hookWorkspaceApprovals)
  const loading = useAppStore((s) => s.userHooksLoading)
  const error = useAppStore((s) => s.userHooksError)
  const busyByKey = useAppStore((s) => s.userHooksBusyByKey)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)

  const refreshUserHooks = useAppStore((s) => s.refreshUserHooks)
  const upsertUserHook = useAppStore((s) => s.upsertUserHook)
  const deleteUserHook = useAppStore((s) => s.deleteUserHook)
  const approveWorkspaceHookConfig = useAppStore((s) => s.approveWorkspaceHookConfig)
  const rejectWorkspaceHookConfig = useAppStore((s) => s.rejectWorkspaceHookConfig)

  const [formOpen, setFormOpen] = useState(false)
  const [form, setForm] = useState<HookFormDraft>(DEFAULT_HOOK_FORM)
  const [validationError, setValidationError] = useState<string | null>(null)
  const [deleteTarget, setDeleteTarget] = useState<UserToolHookSpec | null>(null)

  useEffect(() => {
    void refreshUserHooks(null)
  }, [refreshUserHooks])

  const openCreate = () => {
    setForm({
      ...DEFAULT_HOOK_FORM,
      hookId: `hook-${Date.now().toString(36)}`,
      workspaceScopeId: boundWorkspaces[0]?.scope_id ?? '',
    })
    setValidationError(null)
    setFormOpen(true)
  }

  const openEdit = (spec: UserToolHookSpec) => {
    setForm(formFromHook(spec))
    setValidationError(null)
    setFormOpen(true)
  }

  const handleEventChange = (nextEvent: UserHookEvent) => {
    setForm((prev) => ({
      ...prev,
      event: nextEvent,
      onFailure: nextEvent === 'pre_tool_use' ? 'fail_closed' : 'fail_open',
      runAsync: nextEvent === 'pre_tool_use' ? false : prev.runAsync,
    }))
  }

  const handleSave = async () => {
    const hookId = form.hookId.trim()
    const toolGlob = form.toolMatcherGlob.trim()
    const pathGlob = form.pathMatcherGlob.trim()
    const command = form.command.trim()
    const parsedTimeout = Number(form.timeoutMsText.trim())

    if (!hookId || !toolGlob || !command) {
      setValidationError(t('userHooks.requiredFieldsError'))
      return
    }
    if (pathGlob.includes('..')) {
      setValidationError(t('userHooks.pathTraversalError'))
      return
    }
    if (
      !Number.isInteger(parsedTimeout) ||
      parsedTimeout < MIN_HOOK_TIMEOUT_MS ||
      parsedTimeout > MAX_HOOK_TIMEOUT_MS
    ) {
      setValidationError(
        t('userHooks.timeoutRangeError', {
          min: MIN_HOOK_TIMEOUT_MS,
          max: MAX_HOOK_TIMEOUT_MS,
        }),
      )
      return
    }
    if (form.scopeKind === 'workspace' && !form.workspaceScopeId.trim()) {
      setValidationError(t('userHooks.workspaceRequiredError'))
      return
    }

    setValidationError(null)
    const spec: UserToolHookSpec = {
      hook_id: hookId,
      scope:
        form.scopeKind === 'workspace'
          ? { kind: 'workspace', workspace_scope_id: form.workspaceScopeId.trim() }
          : { kind: 'user_global' },
      event: form.event,
      tool_matcher_glob: toolGlob,
      path_matcher_glob: pathGlob || null,
      command,
      args: form.argsText.trim() ? form.argsText.trim().split(/\s+/) : [],
      timeout_ms: parsedTimeout,
      on_failure: form.onFailure,
      // Security invariant: PreToolUse hooks MUST ALWAYS send `run_async: false`.
      run_async: form.event === 'post_tool_use' ? form.runAsync : false,
      enabled: form.enabled,
      expected_digest: form.expectedDigest,
      description: form.description.trim() || null,
    }
    const saved = await upsertUserHook(spec)
    if (saved) {
      setFormOpen(false)
      setForm(DEFAULT_HOOK_FORM)
    }
  }

  const handleToggleEnabled = async (spec: UserToolHookSpec, nextEnabled: boolean) => {
    await upsertUserHook({
      ...spec,
      enabled: nextEnabled,
      run_async: spec.event === 'post_tool_use' ? Boolean(spec.run_async) : false,
    })
  }

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return
    const ok = await deleteUserHook(deleteTarget.hook_id)
    if (ok) setDeleteTarget(null)
  }

  const saveBusy = Boolean(form.hookId.trim() && busyByKey[`hook:${form.hookId.trim()}`])

  return (
    <section
      data-slot="user-hooks-section"
      aria-label={t('userHooks.title')}
      className="mt-3 flex min-w-0 flex-col gap-3 border-t border-line-soft pt-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <Webhook className="size-4 text-ink-2" aria-hidden="true" />
            <h4 className="text-[13px] font-semibold text-ink">
              {t('userHooks.titleCount', { count: hooks.length })}
            </h4>
          </div>
          <p className="mt-0.5 text-[11.5px] text-ink-3">{t('userHooks.subtitle')}</p>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          <Button size="xs" variant="default" data-user-hook-add-btn onClick={openCreate}>
            <Plus className="size-3" />
            {t('userHooks.addBtn')}
          </Button>
          <Button
            size="xs"
            variant="ghost"
            loading={loading}
            data-user-hook-refresh-btn
            onClick={() => void refreshUserHooks(null)}
          >
            <RefreshCw className="size-3" />
            {t('common.refresh')}
          </Button>
        </div>
      </div>

      {/* Honest security boundary note */}
      <div
        data-user-hooks-security-note
        className="flex items-start gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
      >
        <Shield className="mt-0.5 size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
        <span>{t('userHooks.tightenOnlyNote')}</span>
      </div>

      {error && (
        <div
          role="alert"
          data-user-hooks-error
          className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-red-ink ring-1 ring-line"
        >
          {formatProtocolErrorMessage(error)}
        </div>
      )}

      {formOpen && (
        <div
          data-slot="user-hook-form"
          className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-inset p-3 ring-1 ring-line"
        >
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
            <Field label={t('userHooks.hookIdLabel')}>
              <Input
                value={form.hookId}
                disabled={Boolean(form.editingExistingId)}
                onChange={(e) => setForm((f) => ({ ...f, hookId: e.target.value }))}
                placeholder={t('userHooks.hookIdPlaceholder')}
                aria-label={t('userHooks.hookIdLabel')}
                data-hook-id-input
                className="h-8 font-mono text-[12px]"
              />
            </Field>
            <Field label={t('userHooks.eventLabel')}>
              <StyledSelect
                aria-label={t('userHooks.eventLabel')}
                size="sm"
                value={form.event}
                onValueChange={(v) => handleEventChange(v as UserHookEvent)}
                options={[
                  { value: 'pre_tool_use', label: t('userHooks.eventPreToolUse') },
                  { value: 'post_tool_use', label: t('userHooks.eventPostToolUse') },
                ]}
              />
            </Field>
            <Field label={t('userHooks.scopeLabel')}>
              <StyledSelect
                aria-label={t('userHooks.scopeLabel')}
                size="sm"
                value={form.scopeKind}
                onValueChange={(v) => setForm((f) => ({ ...f, scopeKind: v as 'user_global' | 'workspace' }))}
                options={[
                  { value: 'user_global', label: t('userHooks.scopeUserGlobal') },
                  { value: 'workspace', label: t('userHooks.scopeWorkspace') },
                ]}
              />
            </Field>
          </div>

          {form.scopeKind === 'workspace' && (
            <Field label={t('userHooks.workspaceScopeIdLabel')}>
              {boundWorkspaces.length === 0 && !form.workspaceScopeId ? (
                <p data-hook-workspace-empty className="text-[11.5px] text-ink-3">
                  {t('userHooks.noBoundWorkspacesHint')}
                </p>
              ) : (
                <StyledSelect
                  aria-label={t('userHooks.workspaceScopeIdLabel')}
                  data-hook-workspace-select
                  size="sm"
                  value={form.workspaceScopeId}
                  onValueChange={(v) => setForm((f) => ({ ...f, workspaceScopeId: v }))}
                  placeholder={t('userHooks.workspaceScopeIdPlaceholder')}
                  options={[
                    ...boundWorkspaces.map((ws) => ({
                      value: ws.scope_id,
                      label: readableWorkspaceName(ws, t('chat.workspaceBoundLabel')),
                    })),
                    ...(form.workspaceScopeId &&
                    !boundWorkspaces.some((ws) => ws.scope_id === form.workspaceScopeId)
                      ? [{ value: form.workspaceScopeId, label: form.workspaceScopeId }]
                      : []),
                  ]}
                />
              )}
            </Field>
          )}

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <Field label={t('userHooks.toolMatcherLabel')}>
              <Input
                value={form.toolMatcherGlob}
                onChange={(e) => setForm((f) => ({ ...f, toolMatcherGlob: e.target.value }))}
                placeholder={t('userHooks.toolMatcherPlaceholder')}
                aria-label={t('userHooks.toolMatcherLabel')}
                data-hook-tool-matcher-input
                className="h-8 font-mono text-[12px]"
              />
            </Field>
            <Field label={t('userHooks.pathMatcherLabel')}>
              <Input
                value={form.pathMatcherGlob}
                onChange={(e) => setForm((f) => ({ ...f, pathMatcherGlob: e.target.value }))}
                placeholder={t('userHooks.pathMatcherPlaceholder')}
                aria-label={t('userHooks.pathMatcherLabel')}
                data-hook-path-matcher-input
                className="h-8 font-mono text-[12px]"
              />
            </Field>
          </div>

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <Field label={t('userHooks.commandLabel')}>
              <Input
                value={form.command}
                onChange={(e) => setForm((f) => ({ ...f, command: e.target.value }))}
                placeholder={t('userHooks.commandPlaceholder')}
                aria-label={t('userHooks.commandLabel')}
                data-hook-command-input
                className="h-8 font-mono text-[12px]"
              />
            </Field>
            <Field label={t('userHooks.argsLabel')}>
              <Input
                value={form.argsText}
                onChange={(e) => setForm((f) => ({ ...f, argsText: e.target.value }))}
                placeholder={t('userHooks.argsPlaceholder')}
                aria-label={t('userHooks.argsLabel')}
                data-hook-args-input
                className="h-8 font-mono text-[12px]"
              />
            </Field>
          </div>

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
            <Field label={t('userHooks.timeoutLabel')}>
              <Input
                type="number"
                min={MIN_HOOK_TIMEOUT_MS}
                max={MAX_HOOK_TIMEOUT_MS}
                value={form.timeoutMsText}
                onChange={(e) => setForm((f) => ({ ...f, timeoutMsText: e.target.value }))}
                aria-label={t('userHooks.timeoutLabel')}
                data-hook-timeout-input
                className="h-8 font-mono text-[12px] tabular-nums"
              />
            </Field>
            <Field label={t('userHooks.onFailureLabel')}>
              <StyledSelect
                aria-label={t('userHooks.onFailureLabel')}
                size="sm"
                value={form.onFailure}
                onValueChange={(v) => setForm((f) => ({ ...f, onFailure: v as UserHookFailurePolicy }))}
                options={[
                  { value: 'fail_closed', label: t('userHooks.failClosed') },
                  { value: 'fail_open', label: t('userHooks.failOpen') },
                ]}
              />
            </Field>
            <div className="flex flex-col justify-end gap-1 pb-1">
              <div className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-surface px-2.5 py-1.5 ring-1 ring-line-soft">
                <span className="text-[11.5px] text-ink-2">{t('userHooks.runAsyncLabel')}</span>
                <Switch
                  checked={form.event === 'post_tool_use' ? form.runAsync : false}
                  disabled={form.event === 'pre_tool_use'}
                  aria-label={t('userHooks.runAsyncLabel')}
                  data-hook-run-async-switch
                  onCheckedChange={(checked) => {
                    if (form.event === 'post_tool_use') {
                      setForm((f) => ({ ...f, runAsync: checked }))
                    }
                  }}
                />
              </div>
              {form.event === 'pre_tool_use' && (
                <span className="text-[10.5px] text-ink-3">{t('userHooks.preToolSyncHint')}</span>
              )}
            </div>
          </div>

          <Field label={t('userHooks.descriptionLabel')}>
            <Input
              value={form.description}
              onChange={(e) => setForm((f) => ({ ...f, description: e.target.value }))}
              placeholder={t('userHooks.descriptionPlaceholder')}
              aria-label={t('userHooks.descriptionLabel')}
              data-hook-description-input
              className="h-8 text-[12px]"
            />
          </Field>

          {validationError && (
            <div role="alert" data-user-hook-form-error className="text-[12px] text-red-ink">
              {validationError}
            </div>
          )}

          <div className="flex items-center justify-between gap-2">
            <label className="flex items-center gap-2 text-[12px] text-ink-2">
              <Switch
                checked={form.enabled}
                onCheckedChange={(checked) => setForm((f) => ({ ...f, enabled: checked }))}
                aria-label={t('userHooks.enabledLabel')}
              />
              <span>{t('userHooks.enabledLabel')}</span>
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
                data-user-hook-save-btn
                onClick={() => void handleSave()}
              >
                {form.editingExistingId ? t('common.save') : t('userHooks.addBtn')}
              </Button>
            </div>
          </div>
        </div>
      )}

      {/* Hook List */}
      {hooks.length === 0 ? (
        <div className="rounded-[var(--r-card)] bg-inset px-3 py-4 text-center text-[12px] text-ink-3">
          {t('userHooks.empty')}
        </div>
      ) : (
        <div className="flex flex-col gap-2" data-slot="user-hooks-list">
          {hooks.map((hook) => {
            const busy = Boolean(busyByKey[`hook:${hook.hook_id}`])
            return (
              <div
                key={hook.hook_id}
                data-user-hook-card={hook.hook_id}
                data-user-hook-event={hook.event}
                className="flex flex-col gap-1.5 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                    <span className="font-mono text-[12.5px] font-semibold text-ink">{hook.hook_id}</span>
                    <Badge variant="neutral">
                      {hook.event === 'pre_tool_use'
                        ? t('userHooks.eventPreToolUse')
                        : t('userHooks.eventPostToolUse')}
                    </Badge>
                    <Badge variant="line">
                      {hook.on_failure === 'fail_closed'
                        ? t('userHooks.failClosed')
                        : t('userHooks.failOpen')}
                    </Badge>
                    <Badge variant="line">
                      {hook.scope.kind === 'user_global'
                        ? t('userHooks.scopeUserGlobal')
                        : t('userHooks.scopeWorkspace')}
                    </Badge>
                    {hook.event === 'post_tool_use' && hook.run_async && (
                      <Badge variant="neutral" data-hook-async-badge={hook.hook_id}>
                        {t('userHooks.asyncBadge')}
                      </Badge>
                    )}
                    <span className="font-mono text-[11px] text-ink-3 tabular-nums">
                      {hook.timeout_ms ?? DEFAULT_HOOK_TIMEOUT_MS}ms
                    </span>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <Switch
                      checked={Boolean(hook.enabled)}
                      loading={busy}
                      disabled={busy}
                      aria-label={t('userHooks.toggleHookAria', { id: hook.hook_id })}
                      data-user-hook-toggle={hook.hook_id}
                      onCheckedChange={(checked) => void handleToggleEnabled(hook, checked)}
                    />
                    <Button
                      size="xs"
                      variant="ghost"
                      disabled={busy}
                      data-user-hook-edit={hook.hook_id}
                      onClick={() => openEdit(hook)}
                    >
                      <Pencil className="size-3" />
                      {t('common.edit')}
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      className="text-red-ink"
                      disabled={busy}
                      data-user-hook-delete={hook.hook_id}
                      onClick={() => setDeleteTarget(hook)}
                    >
                      <Trash2 className="size-3" />
                      {t('common.delete')}
                    </Button>
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-2 font-mono text-[11.5px] text-ink-2">
                  <span>tool:{hook.tool_matcher_glob}</span>
                  {hook.path_matcher_glob && <span>path:{hook.path_matcher_glob}</span>}
                  <span className="min-w-0 break-all text-ink-3">
                    {hook.command} {(hook.args ?? []).join(' ')}
                  </span>
                </div>
                {hook.description && <p className="text-[11.5px] text-ink-2">{hook.description}</p>}
              </div>
            )
          })}
        </div>
      )}

      {/* Workspace `.hexagon/hooks.json` Approvals */}
      <div
        data-slot="hook-workspace-approvals"
        className="flex flex-col gap-2 rounded-[var(--r-card)] bg-inset p-3 ring-1 ring-line-soft"
      >
        <div className="flex items-center gap-1.5">
          <ShieldCheck className="size-3.5 text-ink-2" aria-hidden="true" />
          <h5 className="text-[12px] font-semibold text-ink">{t('userHooks.workspaceApprovalsTitle')}</h5>
        </div>
        {approvals.length === 0 ? (
          <p className="text-[11.5px] text-ink-3">{t('userHooks.workspaceApprovalsEmpty')}</p>
        ) : (
          <div className="flex flex-col gap-2">
            {approvals.map((item) => {
              const key = `${item.workspace_scope_id}::${item.rel_path}`
              const busy = Boolean(busyByKey[`hook-approval:${key}`])
              const status = item.status ?? 'pending_approval'
              const meta = approvalTone(status, t)
              const isStale = status === 'stale_digest'
              return (
                <div
                  key={key}
                  data-hook-approval-row={item.rel_path}
                  data-hook-approval-status={status}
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
                    {status !== 'approved' && (
                      <div className="flex items-center gap-1.5">
                        <Button
                          size="xs"
                          variant="ghost"
                          disabled={busy}
                          data-hook-approval-reject={item.rel_path}
                          onClick={() => rejectWorkspaceHookConfig(item.workspace_scope_id, item.rel_path)}
                        >
                          <X className="size-3" />
                          {t('externalMcp.rejectBtn')}
                        </Button>
                        <Button
                          size="xs"
                          variant="primary"
                          loading={busy}
                          disabled={busy}
                          data-hook-approval-approve={item.rel_path}
                          onClick={() =>
                            void approveWorkspaceHookConfig(
                              item.workspace_scope_id,
                              item.rel_path,
                              item.sha256,
                            )
                          }
                        >
                          <Check className="size-3" />
                          {t('externalMcp.approveBtn')}
                        </Button>
                      </div>
                    )}
                  </div>
                  <div className="flex flex-wrap items-center gap-2 font-mono text-[11px] text-ink-3">
                    <span>{item.workspace_scope_id}</span>
                    <span title={item.sha256}>SHA-256: {item.sha256.slice(0, 12)}…</span>
                    <span>
                      dev:{item.dev} ino:{item.ino}
                    </span>
                    {item.hook_ids && item.hook_ids.length > 0 && (
                      <span>({item.hook_ids.join(', ')})</span>
                    )}
                  </div>
                  {isStale && (
                    <div
                      role="alert"
                      data-hook-approval-tampered={item.rel_path}
                      className="flex items-center gap-1.5 text-[11.5px] text-red-ink"
                    >
                      <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
                      <span>{t('userHooks.tamperedWarning')}</span>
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
        <DialogContent busy={Boolean(deleteTarget && busyByKey[`hook:${deleteTarget.hook_id}`])}>
          <DialogHeader>
            <DialogIcon tone="err">
              <ShieldAlert className="size-4" />
            </DialogIcon>
            <DialogTitle>{t('userHooks.deleteConfirmTitle')}</DialogTitle>
          </DialogHeader>
          <DialogDescription>
            {t('userHooks.deleteConfirmDesc', { id: deleteTarget?.hook_id ?? '' })}
          </DialogDescription>
          <DialogFooter>
            <Button size="xs" variant="ghost" onClick={() => setDeleteTarget(null)}>
              {t('common.cancel')}
            </Button>
            <Button
              size="xs"
              variant="danger"
              loading={Boolean(deleteTarget && busyByKey[`hook:${deleteTarget.hook_id}`])}
              data-user-hook-confirm-delete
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
