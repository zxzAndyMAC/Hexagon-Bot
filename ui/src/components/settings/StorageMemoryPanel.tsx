// Wave 3.4A Tab 7: Storage & Memory Panel (Disk Breakdown + Dual-Layer Memory + Keyless Backup).
import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { HardDrive, RefreshCw, Trash2 } from 'lucide-react'
import type { StorageBucketKind, StorageCleanupTarget } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { formatBytes } from '@/lib/formatBytes'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { GlobalProjectMemoryPanel } from './GlobalProjectMemoryPanel'
import { ArchivedSessionsPanel } from './ArchivedSessionsPanel'
import { ConfigBackupPanel } from './ConfigBackupPanel'

const BUCKET_ORDER: StorageBucketKind[] = [
  'spool',
  'checkpoints',
  'debug_logs',
  'assets',
  'snapshots',
  'database',
]

const BUCKET_META: Record<
  StorageBucketKind,
  { labelKey: string; descKey: string; cleanupTarget: StorageCleanupTarget | null }
> = {
  spool: { labelKey: 'storage.bucketSpool', descKey: 'storage.bucketSpoolDesc', cleanupTarget: 'spool_cache' },
  checkpoints: {
    labelKey: 'storage.bucketCheckpoints',
    descKey: 'storage.bucketCheckpointsDesc',
    cleanupTarget: 'stale_checkpoints',
  },
  debug_logs: {
    labelKey: 'storage.bucketDebugLogs',
    descKey: 'storage.bucketDebugLogsDesc',
    cleanupTarget: 'debug_logs',
  },
  assets: {
    labelKey: 'storage.bucketAssets',
    descKey: 'storage.bucketAssetsDesc',
    cleanupTarget: 'orphan_assets',
  },
  snapshots: {
    labelKey: 'storage.bucketSnapshots',
    descKey: 'storage.bucketSnapshotsDesc',
    cleanupTarget: 'old_snapshots',
  },
  database: {
    labelKey: 'storage.bucketDatabase',
    descKey: 'storage.bucketDatabaseDesc',
    cleanupTarget: null,
  },
}

const SAFE_CACHE_TARGETS: StorageCleanupTarget[] = [
  'spool_cache',
  'debug_logs',
  'old_snapshots',
  'orphan_assets',
  'stale_checkpoints',
]

export function StorageMemoryPanel() {
  const { t } = useTranslation()
  const storageSummary = useAppStore((s) => s.storageSummary)
  const storageLoading = useAppStore((s) => s.storageLoading)
  const storageCleaning = useAppStore((s) => s.storageCleaning)
  const refreshStorageSummary = useAppStore((s) => s.refreshStorageSummary)
  const cleanStorage = useAppStore((s) => s.cleanStorage)

  useEffect(() => {
    void refreshStorageSummary()
  }, [refreshStorageSummary])

  const bucketByKind = new Map((storageSummary?.buckets ?? []).map((b) => [b.kind, b]))
  const totalBytes = storageSummary?.total_bytes ?? 0
  const reclaimableBytes = storageSummary?.reclaimable_bytes ?? 0
  const daemonRssBytes = storageSummary?.daemon_rss_bytes ?? 0

  return (
    <div className="flex min-w-0 flex-col gap-4" data-slot="storage-memory-tab">
      {/* Card 1: Disk Breakdown & Safe Cache Cleanup */}
      <section
        data-slot="storage-breakdown-card"
        aria-label={t('storage.diskTitle')}
        className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <HardDrive className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
              <h3 className="truncate text-[13.5px] font-semibold text-ink">{t('storage.diskTitle')}</h3>
              <span className="font-mono text-[12px] font-medium tabular-nums text-ink" data-storage-total>
                {formatBytes(totalBytes)}
              </span>
              <Badge variant="neutral" data-storage-rss>
                <span className="font-mono tabular-nums">
                  {t('storage.daemonRssLabel', { size: formatBytes(daemonRssBytes) })}
                </span>
              </Badge>
            </div>
            <p className="mt-0.5 truncate text-[11.5px] text-ink-2" title={t('storage.safeCleanHint')}>
              {t('storage.safeCleanHint')}
            </p>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            <Button
              size="xs"
              variant="ink"
              loading={storageCleaning}
              disabled={reclaimableBytes === 0}
              data-storage-clean-all-btn
              onClick={() => void cleanStorage(SAFE_CACHE_TARGETS)}
            >
              <Trash2 className="size-3" />
              <span className="truncate">{t('storage.cleanSafeCacheBtn')}</span>
            </Button>
            <IconButton
              size="sm"
              label={t('common.refresh')}
              loading={storageLoading}
              onClick={() => void refreshStorageSummary()}
            >
              <RefreshCw className="size-3.5" />
            </IconButton>
          </div>
        </div>

        <div
          data-slot="storage-bucket-list"
          className="divide-y divide-line-soft overflow-hidden rounded-[var(--r-sm)] bg-inset shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          {BUCKET_ORDER.map((kind) => {
            const meta = BUCKET_META[kind]
            const usage = bucketByKind.get(kind)
            const bytes = usage?.bytes ?? 0
            const reclaimable = usage?.reclaimable_bytes ?? 0
            const isDatabase = kind === 'database'
            return (
              <div
                key={kind}
                data-storage-bucket={kind}
                className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-[12px]"
              >
                <div className="min-w-0 flex-1">
                  <div className="truncate font-medium text-ink">{t(meta.labelKey)}</div>
                  <div className="truncate text-[11px] text-ink-3" title={t(meta.descKey)}>
                    {t(meta.descKey)}
                  </div>
                </div>
                <div className="flex shrink-0 items-center gap-2.5">
                  <span className="font-mono text-[11.5px] tabular-nums text-ink">{formatBytes(bytes)}</span>
                  {isDatabase ? (
                    <span
                      data-storage-db-protected
                      className="rounded-full bg-surface px-2 py-0.5 text-[10.5px] text-ink-3 ring-1 ring-line-soft"
                    >
                      {t('storage.coreLedgerProtected')}
                    </span>
                  ) : (
                    <Button
                      size="xs"
                      variant="ghost"
                      disabled={storageCleaning || reclaimable === 0 || !meta.cleanupTarget}
                      data-storage-clean-bucket={kind}
                      onClick={() => {
                        if (meta.cleanupTarget) void cleanStorage([meta.cleanupTarget])
                      }}
                    >
                      {t('storage.cleanBtn')}
                    </Button>
                  )}
                </div>
              </div>
            )
          })}
        </div>
      </section>

      <GlobalProjectMemoryPanel />
      <ArchivedSessionsPanel />
      <ConfigBackupPanel />
    </div>
  )
}
