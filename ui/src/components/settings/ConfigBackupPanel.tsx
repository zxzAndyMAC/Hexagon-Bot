// Wave 3.4A Keyless Config Backup Export & Preview/Confirm Import Card for Settings -> Storage & Memory.
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Copy, Download, Lock, Upload } from 'lucide-react'
import type { ConfigImportMode } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { toastOk } from '@/toast'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Textarea } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'

export function ConfigBackupPanel() {
  const { t } = useTranslation()
  const configBackupExport = useAppStore((s) => s.configBackupExport)
  const configBackupPreview = useAppStore((s) => s.configBackupPreview)
  const configBackupBusy = useAppStore((s) => s.configBackupBusy)
  const exportConfigBackup = useAppStore((s) => s.exportConfigBackup)
  const exportArtifactFile = useAppStore((s) => s.exportArtifactFile)
  const previewConfigBackupImport = useAppStore((s) => s.previewConfigBackupImport)
  const applyConfigBackupImport = useAppStore((s) => s.applyConfigBackupImport)
  const clearConfigBackupPreview = useAppStore((s) => s.clearConfigBackupPreview)

  const [importOpen, setImportOpen] = useState(false)
  const [importMode, setImportMode] = useState<ConfigImportMode>('merge')
  const [payloadText, setPayloadText] = useState('')

  const handleExport = async () => {
    const exported = await exportConfigBackup({ silentToast: true })
    if (!exported) return
    await exportArtifactFile({
      kind: 'json',
      filenameSuggested: `hexagon-config-backup-${new Date(exported.exported_at_ms).toISOString().slice(0, 10)}.json`,
      content: exported.payload_json,
      encoding: 'utf8',
    })
  }

  const handleCopyExport = () => {
    if (!configBackupExport) return
    void navigator.clipboard?.writeText(configBackupExport.payload_json).catch(() => {})
    toastOk(t('common.copied'))
  }

  const handleConfirmImport = async () => {
    if (!payloadText.trim()) return
    const ok = await applyConfigBackupImport(payloadText, importMode)
    if (ok) {
      setPayloadText('')
      setImportOpen(false)
    }
  }

  return (
    <section
      data-slot="config-backup-panel"
      aria-label={t('storage.backupTitle')}
      className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <Lock className="size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
            <h3 className="truncate text-[13.5px] font-semibold text-ink">{t('storage.backupTitle')}</h3>
          </div>
          <p className="mt-0.5 truncate text-[11.5px] text-ink-2" title={t('storage.backupKeylessNote')}>
            {t('storage.backupKeylessNote')}
          </p>
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          <Button
            size="xs"
            variant="default"
            loading={configBackupBusy}
            data-backup-export-btn
            onClick={() => void handleExport()}
          >
            <Download className="size-3" />
            <span className="truncate">{t('storage.backupExportBtn')}</span>
          </Button>
          <Button
            size="xs"
            variant="default"
            data-backup-toggle-import-btn
            onClick={() => {
              setImportOpen((v) => !v)
              clearConfigBackupPreview()
            }}
          >
            <Upload className="size-3" />
            <span className="truncate">{t('storage.backupImportBtn')}</span>
          </Button>
        </div>
      </div>

      {configBackupExport && (
        <div
          data-slot="backup-export-receipt"
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
        >
          <div className="flex min-w-0 items-center gap-2">
            <Badge variant="neutral">{t('storage.backupSecretsOmittedBadge')}</Badge>
            <span className="truncate font-mono text-[11px] tabular-nums text-ink-3">
              sha256:{configBackupExport.checksum_sha256.slice(0, 12)}
            </span>
          </div>
          <Button size="xs" variant="ghost" onClick={handleCopyExport}>
            <Copy className="size-3" />
            {t('common.copy')}
          </Button>
        </div>
      )}

      {importOpen && (
        <div
          data-slot="backup-import-box"
          className="flex flex-col gap-2.5 rounded-[var(--r-sm)] bg-inset p-3 ring-1 ring-line-soft"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-[12px] font-medium text-ink">{t('storage.backupModeLabel')}</span>
            <div className="w-[180px]">
              <StyledSelect
                aria-label={t('storage.backupModeLabel')}
                data-backup-mode-select
                size="xs"
                value={importMode}
                onValueChange={(v) => {
                  setImportMode(v as ConfigImportMode)
                  clearConfigBackupPreview()
                }}
                options={[
                  { value: 'merge', label: t('storage.backupModeMerge') },
                  { value: 'replace_settings', label: t('storage.backupModeReplace') },
                ]}
              />
            </div>
          </div>

          <Textarea
            rows={4}
            value={payloadText}
            onChange={(e) => {
              setPayloadText(e.target.value)
              clearConfigBackupPreview()
            }}
            placeholder={t('storage.backupPayloadPlaceholder')}
            aria-label={t('storage.backupPayloadPlaceholder')}
            data-backup-payload-input
            className="font-mono text-[11.5px]"
          />

          {configBackupPreview && (
            <div
              data-slot="backup-import-preview"
              className="flex flex-col gap-1.5 rounded-[var(--r-xs)] bg-surface p-2.5 text-[11.5px] ring-1 ring-line-soft"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="font-medium text-ink">
                  {configBackupPreview.valid
                    ? t('storage.backupPreviewReady')
                    : t('storage.backupPreviewInvalid')}
                </span>
                {configBackupPreview.requires_host_approval && (
                  <Badge variant="neutral">{t('storage.backupApprovalRequired')}</Badge>
                )}
              </div>
              {configBackupPreview.valid && (
                <div className="flex flex-wrap gap-3 font-mono text-[11px] tabular-nums text-ink-2">
                  <span>{t('storage.backupPreviewSettings', { count: configBackupPreview.settings_changes })}</span>
                  <span>{t('storage.backupPreviewBots', { count: configBackupPreview.bots_added })}</span>
                  <span>{t('storage.backupPreviewGroups', { count: configBackupPreview.groups_added })}</span>
                  <span>{t('storage.backupPreviewServices', { count: configBackupPreview.services_added })}</span>
                </div>
              )}
              {(configBackupPreview.warnings ?? []).map((w, idx) => (
                <p key={idx} className="m-0 text-[11px] text-orange-ink">
                  {w}
                </p>
              ))}
            </div>
          )}

          <div className="flex items-center justify-end gap-1.5">
            <Button
              size="xs"
              variant="default"
              loading={configBackupBusy}
              disabled={!payloadText.trim()}
              data-backup-preview-btn
              onClick={() => void previewConfigBackupImport(payloadText, importMode)}
            >
              {t('storage.backupPreviewBtn')}
            </Button>
            <Button
              size="xs"
              variant="ink"
              loading={configBackupBusy}
              disabled={!configBackupPreview?.valid}
              data-backup-confirm-import-btn
              onClick={() => void handleConfirmImport()}
            >
              {t('storage.backupConfirmImportBtn')}
            </Button>
          </div>
        </div>
      )}
    </section>
  )
}
