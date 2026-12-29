// Wave P1-6B (D61): Declarative Tier 0 CLI Adapter Manifests CRUD Section.
// Security invariants:
// - Absolute binary paths only (`/`), zero shell metacharacters, zero `..` traversal.
// - Restricted `env_allowlist` (`LANG`, `LC_ALL` only) — zero plaintext secrets/credentials.
// - Safe anchored `session_id_regex` (`^[...]+$`) & relative `transcript_glob`.
// - Per-key busy locks + cancelable delete confirmation + zero native `<select>`.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Pencil, Plus, RefreshCw, Terminal, Trash2 } from 'lucide-react'
import type { CliAdapterManifest } from '@hexagon/protocol-ts'
import type { AcpCliIconMeta } from '@/acpCliIcons'
import { useAppStore } from '@/store'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { iconKeyForBackend } from '@/providerIcons'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Tier0CliPresetDirectory } from './Tier0CliPresetDirectory'
import {
  ALLOWED_TIER0_ENV_KEYS,
  validateCliAdapterManifestDraft,
} from '@/stores/enginesD61Slice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Dot } from '@/components/ui/dot'
import { Field, Input } from '@/components/ui/input'
import { InlineError } from '@/components/ui/inline-error'
import { Switch } from '@/components/ui/switch'

interface ManifestFormDraft {
  editingExistingId: string | null
  manifestId: string
  displayName: string
  binPath: string
  binSha256: string
  newArgsText: string
  resumeArgsText: string
  sessionIdRegex: string
  transcriptGlob: string
  envAllowlist: string[]
  supportsSlashEscape: boolean
  enabled: boolean
  updatedAtMs: number
}

const DEFAULT_FORM: ManifestFormDraft = {
  editingExistingId: null,
  manifestId: '',
  displayName: '',
  binPath: '',
  binSha256: '',
  newArgsText: '',
  resumeArgsText: '--resume {session_id}',
  sessionIdRegex: '^[A-Za-z0-9_-]+$',
  transcriptGlob: '',
  envAllowlist: ['LANG', 'LC_ALL'],
  supportsSlashEscape: true,
  enabled: true,
  updatedAtMs: 0,
}

function formFromManifest(m: CliAdapterManifest): ManifestFormDraft {
  return {
    editingExistingId: m.manifest_id,
    manifestId: m.manifest_id,
    displayName: m.display_name,
    binPath: m.bin_path,
    binSha256: m.bin_sha256 ?? '',
    newArgsText: (m.new_args ?? []).join(' '),
    resumeArgsText: (m.resume_args ?? []).join(' '),
    sessionIdRegex: m.session_id_regex ?? '',
    transcriptGlob: m.transcript_glob ?? '',
    envAllowlist: [...(m.env_allowlist ?? [])],
    supportsSlashEscape: Boolean(m.supports_slash_escape),
    enabled: m.enabled ?? true,
    updatedAtMs: m.updated_at_ms ?? 0,
  }
}

function splitArgTokens(raw: string): string[] {
  return raw
    .trim()
    .split(/\s+/)
    .filter((token) => token.length > 0)
}

function draftToManifest(draft: ManifestFormDraft): CliAdapterManifest {
  return {
    manifest_id: draft.manifestId.trim(),
    display_name: draft.displayName.trim(),
    bin_path: draft.binPath.trim(),
    bin_sha256: draft.binSha256.trim() ? draft.binSha256.trim() : null,
    new_args: splitArgTokens(draft.newArgsText),
    resume_args: splitArgTokens(draft.resumeArgsText),
    session_id_regex: draft.sessionIdRegex.trim() ? draft.sessionIdRegex.trim() : null,
    transcript_glob: draft.transcriptGlob.trim() ? draft.transcriptGlob.trim() : null,
    env_allowlist: draft.envAllowlist,
    supports_slash_escape: draft.supportsSlashEscape,
    enabled: draft.enabled,
    updated_at_ms: draft.updatedAtMs,
  }
}

export function Tier0CliManifestSection() {
  const { t } = useTranslation()
  const manifests = useAppStore((s) => s.cliAdapterManifests)
  const loaded = useAppStore((s) => s.cliAdapterManifestsLoaded)
  const loading = useAppStore((s) => s.cliAdapterManifestsLoading)
  const storeError = useAppStore((s) => s.cliAdapterManifestsError)
  const busyById = useAppStore((s) => s.cliAdapterManifestBusyById)
  const refreshManifests = useAppStore((s) => s.refreshCliAdapterManifests)
  const upsertManifest = useAppStore((s) => s.upsertCliAdapterManifest)
  const deleteManifest = useAppStore((s) => s.deleteCliAdapterManifest)

  const [dialogOpen, setDialogOpen] = useState(false)
  const [draft, setDraft] = useState<ManifestFormDraft>(DEFAULT_FORM)
  const [formError, setFormError] = useState<string | null>(null)
  const [deleteTarget, setDeleteTarget] = useState<CliAdapterManifest | null>(null)

  useEffect(() => {
    if (!loaded) {
      void refreshManifests()
    }
  }, [loaded, refreshManifests])

  const clearManifestErrors = () => {
    setFormError(null)
    if (useAppStore.getState().cliAdapterManifestsError !== null) {
      useAppStore.setState({ cliAdapterManifestsError: null })
    }
  }

  const closeDialog = () => {
    clearManifestErrors()
    setDialogOpen(false)
  }

  const openAddDialog = () => {
    setDraft(DEFAULT_FORM)
    clearManifestErrors()
    setDialogOpen(true)
  }

  const openPresetDialog = (entry: AcpCliIconMeta) => {
    const existing = manifests.find((m) => m.manifest_id === entry.slug)
    if (existing) {
      openEditDialog(existing)
      return
    }
    setDraft({
      ...DEFAULT_FORM,
      manifestId: entry.slug,
      displayName: entry.name,
      binPath: `/opt/homebrew/bin/${entry.slug}`,
    })
    clearManifestErrors()
    setDialogOpen(true)
  }

  const openEditDialog = (manifest: CliAdapterManifest) => {
    setDraft(formFromManifest(manifest))
    clearManifestErrors()
    setDialogOpen(true)
  }

  const toggleEnvKey = (key: string) => {
    setDraft((prev) => {
      const has = prev.envAllowlist.includes(key)
      return {
        ...prev,
        envAllowlist: has
          ? prev.envAllowlist.filter((k) => k !== key)
          : [...prev.envAllowlist, key],
      }
    })
  }

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault()
    const candidate = draftToManifest(draft)
    const validationErr = validateCliAdapterManifestDraft(candidate)
    if (validationErr) {
      setFormError(t(`tier0Manifest.errors.${validationErr.code}`))
      return
    }
    setFormError(null)
    const saved = await upsertManifest(candidate)
    if (saved) {
      setDialogOpen(false)
    }
  }

  const handleToggleEnabled = async (manifest: CliAdapterManifest, nextEnabled: boolean) => {
    await upsertManifest({
      ...manifest,
      enabled: nextEnabled,
    })
  }

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return
    const ok = await deleteManifest(deleteTarget.manifest_id)
    if (ok) {
      setDeleteTarget(null)
    }
  }

  const activeBusy = Boolean(draft.manifestId.trim() && busyById[draft.manifestId.trim()])

  return (
    <section
      aria-label={t('tier0Manifest.sectionTitle')}
      data-slot="tier0-cli-manifest-section"
      className="mt-2 flex flex-col gap-3 border-t border-line-soft pt-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <Terminal className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
            <h3 className="text-[15px] font-semibold tracking-[-.01em] text-ink">
              {t('tier0Manifest.sectionTitle')}
            </h3>
            <Badge variant="line" className="font-mono tabular-nums">
              {manifests.length}
            </Badge>
          </div>
          <p className="mt-0.5 text-[12px] text-ink-3">{t('tier0Manifest.sectionSubtitle')}</p>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <Button
            size="xs"
            variant="ghost"
            loading={loading}
            data-tier0-refresh-btn
            onClick={() => void refreshManifests()}
          >
            <RefreshCw className="size-3" />
            {t('common.refresh')}
          </Button>
          <Button
            size="xs"
            variant="primary"
            data-tier0-add-btn
            onClick={openAddDialog}
          >
            <Plus className="size-3" />
            {t('tier0Manifest.addManifest')}
          </Button>
        </div>
      </div>

      {storeError && !dialogOpen && (
        <InlineError
          data-slot="tier0-manifest-error"
          title={formatProtocolErrorMessage(storeError)}
          code={storeError.code}
          details={storeError.details}
        />
      )}

      {manifests.length === 0 ? (
        <div
          data-slot="tier0-manifest-empty"
          className="rounded-[var(--r-card)] bg-inset px-4 py-5 text-center text-[12.5px] text-ink-3 ring-1 ring-line-soft"
        >
          {t('tier0Manifest.emptyState')}
        </div>
      ) : (
        <div className="flex flex-col gap-2" data-slot="tier0-manifest-list">
          {manifests.map((m) => {
            const busy = Boolean(busyById[m.manifest_id])
            const enabled = m.enabled ?? true
            return (
              <Card
                key={m.manifest_id}
                data-cli-manifest-card={m.manifest_id}
                data-cli-manifest-enabled={enabled ? 'true' : 'false'}
                className="flex flex-col"
              >
                <CardHeader className="flex flex-row items-center justify-between gap-2 pb-2">
                  <div className="flex min-w-0 flex-wrap items-center gap-2">
                    <ProviderIcon
                      iconKey={iconKeyForBackend(m.manifest_id, undefined, undefined, 'cli', m.display_name) || 'acp'}
                      size={20}
                    />
                    <Dot tone={enabled ? 'on' : 'off'} />
                    <CardTitle className="truncate text-[13.5px]">{m.display_name}</CardTitle>
                    <Badge variant="line" className="font-mono text-[11px]">
                      {m.manifest_id}
                    </Badge>
                    {m.supports_slash_escape && (
                      <Badge variant="neutral" className="text-[11px]">
                        {t('tier0Manifest.slashEscapeBadge')}
                      </Badge>
                    )}
                  </div>
                  <div className="flex shrink-0 items-center gap-2">
                    <Switch
                      checked={enabled}
                      disabled={busy}
                      aria-label={t('tier0Manifest.toggleEnabledAria', { name: m.display_name })}
                      data-toggle-cli-manifest={m.manifest_id}
                      onCheckedChange={(checked) => void handleToggleEnabled(m, checked)}
                    />
                    <Button
                      size="xs"
                      variant="ghost"
                      disabled={busy}
                      data-edit-cli-manifest={m.manifest_id}
                      onClick={() => openEditDialog(m)}
                    >
                      <Pencil className="size-3" />
                      {t('common.edit')}
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      className="text-red-ink"
                      disabled={busy}
                      data-delete-cli-manifest={m.manifest_id}
                      onClick={() => setDeleteTarget(m)}
                    >
                      <Trash2 className="size-3" />
                      {t('common.delete')}
                    </Button>
                  </div>
                </CardHeader>

                <CardContent className="flex flex-col gap-1.5 pt-0 text-[12px] text-ink-2">
                  <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
                    <span>
                      <span className="text-ink-3">{t('tier0Manifest.binPathLabel')}: </span>
                      <code className="font-mono text-[11.5px] text-ink" data-cli-manifest-bin-path>
                        {m.bin_path}
                      </code>
                    </span>
                    {m.transcript_glob && (
                      <span>
                        <span className="text-ink-3">{t('tier0Manifest.transcriptGlobLabel')}: </span>
                        <code className="font-mono text-[11.5px] text-ink">{m.transcript_glob}</code>
                      </span>
                    )}
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5 text-[11px] text-ink-3">
                    {(m.resume_args ?? []).length > 0 && (
                      <span className="rounded bg-inset px-1.5 py-0.5 font-mono text-ink-2 ring-1 ring-line-soft">
                        {(m.resume_args ?? []).join(' ')}
                      </span>
                    )}
                    {(m.env_allowlist ?? []).map((envKey) => (
                      <Badge key={envKey} variant="line" className="font-mono text-[10.5px]">
                        {envKey}
                      </Badge>
                    ))}
                  </div>
                </CardContent>
              </Card>
            )
          })}
        </div>
      )}

      <Tier0CliPresetDirectory
        configuredIds={new Set(manifests.map((m) => m.manifest_id))}
        onSelectPreset={openPresetDialog}
      />

      <Dialog open={dialogOpen} onOpenChange={(open) => { if (!open) closeDialog() }}>
        <DialogContent className="w-[min(560px,calc(100vw-32px))]" data-slot="cli-manifest-dialog">
          <DialogHeader>
            <DialogTitle>
              {draft.editingExistingId
                ? t('tier0Manifest.editDialogTitle')
                : t('tier0Manifest.addDialogTitle')}
            </DialogTitle>
          </DialogHeader>
          <DialogDescription>{t('tier0Manifest.dialogDesc')}</DialogDescription>

          {(formError || storeError) && (
            <InlineError
              data-slot="cli-manifest-form-error"
              title={formError ?? formatProtocolErrorMessage(storeError!)}
              code={formError ? 'validation_failed' : storeError?.code}
              details={formError ? undefined : storeError?.details}
            />
          )}

          <form onSubmit={(e) => void handleSubmit(e)} className="flex flex-col gap-3">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Field label={t('tier0Manifest.manifestIdLabel')}>
                <Input
                  data-tier0-input-id
                  disabled={draft.editingExistingId !== null}
                  value={draft.manifestId}
                  onChange={(e) => setDraft((prev) => ({ ...prev, manifestId: e.target.value }))}
                  placeholder="custom-cli"
                  className="font-mono text-[12px]"
                />
              </Field>
              <Field label={t('tier0Manifest.displayNameLabel')}>
                <Input
                  data-tier0-input-name
                  value={draft.displayName}
                  onChange={(e) => setDraft((prev) => ({ ...prev, displayName: e.target.value }))}
                  placeholder="Custom CLI"
                  className="text-[12px]"
                />
              </Field>
            </div>

            <Field
              label={t('tier0Manifest.binPathLabel')}
              help={t('tier0Manifest.binPathHelp')}
            >
              <Input
                data-tier0-input-bin-path
                value={draft.binPath}
                onChange={(e) => setDraft((prev) => ({ ...prev, binPath: e.target.value }))}
                placeholder="/opt/homebrew/bin/custom-cli"
                className="font-mono text-[12px]"
              />
            </Field>

            <Field
              label={t('tier0Manifest.binSha256Label')}
              help={t('tier0Manifest.binSha256Help')}
            >
              <Input
                data-tier0-input-bin-sha256
                value={draft.binSha256}
                onChange={(e) => setDraft((prev) => ({ ...prev, binSha256: e.target.value }))}
                placeholder={t('tier0Manifest.binSha256Placeholder')}
                className="font-mono text-[12px]"
              />
            </Field>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Field label={t('tier0Manifest.newArgsLabel')}>
                <Input
                  data-tier0-input-new-args
                  value={draft.newArgsText}
                  onChange={(e) => setDraft((prev) => ({ ...prev, newArgsText: e.target.value }))}
                  placeholder="--no-telemetry"
                  className="font-mono text-[12px]"
                />
              </Field>
              <Field
                label={t('tier0Manifest.resumeArgsLabel')}
                help={t('tier0Manifest.resumeArgsHelp')}
              >
                <Input
                  data-tier0-input-resume-args
                  value={draft.resumeArgsText}
                  onChange={(e) => setDraft((prev) => ({ ...prev, resumeArgsText: e.target.value }))}
                  placeholder="--resume {session_id}"
                  className="font-mono text-[12px]"
                />
              </Field>
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Field
                label={t('tier0Manifest.sessionRegexLabel')}
                help={t('tier0Manifest.sessionRegexHelp')}
              >
                <Input
                  data-tier0-input-session-regex
                  value={draft.sessionIdRegex}
                  onChange={(e) => setDraft((prev) => ({ ...prev, sessionIdRegex: e.target.value }))}
                  placeholder="^[A-Za-z0-9_-]+$"
                  className="font-mono text-[12px]"
                />
              </Field>
              <Field
                label={t('tier0Manifest.transcriptGlobLabel')}
                help={t('tier0Manifest.transcriptGlobHelp')}
              >
                <Input
                  data-tier0-input-transcript-glob
                  value={draft.transcriptGlob}
                  onChange={(e) => setDraft((prev) => ({ ...prev, transcriptGlob: e.target.value }))}
                  placeholder=".cli/transcript-*.jsonl"
                  className="font-mono text-[12px]"
                />
              </Field>
            </div>

            <Field
              label={t('tier0Manifest.envAllowlistLabel')}
              help={t('tier0Manifest.envAllowlistHelp')}
            >
              <div className="flex flex-wrap items-center gap-2">
                {ALLOWED_TIER0_ENV_KEYS.map((envKey) => {
                  const selected = draft.envAllowlist.includes(envKey)
                  return (
                    <button
                      key={envKey}
                      type="button"
                      data-tier0-env-key={envKey}
                      aria-pressed={selected}
                      onClick={() => toggleEnvKey(envKey)}
                      className={[
                        'hx-focus cursor-pointer rounded-full px-2.5 py-1 font-mono text-[11.5px] ring-1 transition-colors',
                        selected
                          ? 'bg-hover-2 font-medium text-ink ring-line-strong'
                          : 'bg-inset text-ink-3 ring-line-soft hover:bg-hover hover:text-ink',
                      ].join(' ')}
                    >
                      {envKey}
                    </button>
                  )
                })}
              </div>
            </Field>

            <div className="flex flex-wrap items-center justify-between gap-3 rounded-[var(--r-sm)] bg-inset px-3 py-2 ring-1 ring-line-soft">
              <label className="flex cursor-pointer items-center gap-2 text-[12px] text-ink">
                <Switch
                  checked={draft.supportsSlashEscape}
                  data-tier0-switch-slash
                  onCheckedChange={(checked) =>
                    setDraft((prev) => ({ ...prev, supportsSlashEscape: checked }))
                  }
                />
                <span>{t('tier0Manifest.supportsSlashLabel')}</span>
              </label>
              <label className="flex cursor-pointer items-center gap-2 text-[12px] text-ink">
                <Switch
                  checked={draft.enabled}
                  data-tier0-switch-enabled
                  onCheckedChange={(checked) =>
                    setDraft((prev) => ({ ...prev, enabled: checked }))
                  }
                />
                <span>{t('tier0Manifest.enabledLabel')}</span>
              </label>
            </div>

            <DialogFooter>
              <Button type="button" size="sm" variant="ghost" onClick={closeDialog}>
                {t('common.cancel')}
              </Button>
              <Button
                type="submit"
                size="sm"
                variant="primary"
                loading={activeBusy}
                data-tier0-save-btn
              >
                {t('common.save')}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <Dialog open={deleteTarget !== null} onOpenChange={(open) => { if (!open) setDeleteTarget(null) }}>
        <DialogContent className="w-[min(420px,calc(100vw-32px))]" data-slot="delete-cli-manifest-dialog">
          <DialogHeader>
            <DialogTitle>{t('tier0Manifest.deleteDialogTitle')}</DialogTitle>
          </DialogHeader>
          <DialogDescription>
            {deleteTarget
              ? t('tier0Manifest.deleteDialogDesc', { name: deleteTarget.display_name })
              : ''}
          </DialogDescription>
          <DialogFooter>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              data-tier0-delete-cancel
              onClick={() => setDeleteTarget(null)}
            >
              {t('common.cancel')}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="danger"
              loading={Boolean(deleteTarget && busyById[deleteTarget.manifest_id])}
              data-tier0-delete-confirm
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
