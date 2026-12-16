// D34 + D37 Top-Left Unified Update Center Button & Popover (Hexagon App D21 + CLI/ACP updates).
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { ArrowDownToLine, X } from 'lucide-react'
import { useAppStore } from '@/store'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { computeDownwardPopoverStyle } from './popoverPosition'

export function UpdateCenterPopover({ compact = false }: { compact?: boolean } = {}) {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const backendUpdates = useAppStore((s) => s.backendUpdates)
  const backendUpdatePlans = useAppStore((s) => s.backendUpdatePlans)
  const upgradeStatus = useAppStore((s) => s.upgradeStatus)
  const prepareBackendUpdate = useAppStore((s) => s.prepareBackendUpdate)
  const confirmBackendUpdate = useAppStore((s) => s.confirmBackendUpdate)
  const refreshBackendUpdates = useAppStore((s) => s.refreshBackendUpdates)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)

  const [open, setOpen] = useState(false)
  const [pos, setPos] = useState<CSSProperties | null>(null)
  const anchorRef = useRef<HTMLButtonElement | null>(null)
  const popRef = useRef<HTMLDivElement | null>(null)

  const pendingBackendUpdates = useMemo(
    () => backendUpdates.filter((u) => u.status === 'update_available'),
    [backendUpdates],
  )
  const hasAppUpdate =
    upgradeStatus?.phase.kind === 'downloading' ||
    upgradeStatus?.phase.kind === 'staged_verified' ||
    upgradeStatus?.phase.kind === 'trial_boot'
  const totalCount = (hasAppUpdate ? 1 : 0) + pendingBackendUpdates.length

  useLayoutEffect(() => {
    if (!open) return
    const update = () => setPos(computeDownwardPopoverStyle(anchorRef.current, 340, false))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [open])

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false)
    }
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node
      if (anchorRef.current?.contains(target) || popRef.current?.contains(target)) return
      setOpen(false)
    }
    window.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [open])

  return (
    <>
      <button
        ref={anchorRef}
        type="button"
        data-updates-badge-btn
        aria-label={t('updates.centerTitle')}
        title={t('updates.centerTitle')}
        onClick={() => setOpen((v) => !v)}
        className={[
          'hx-focus relative inline-flex shrink-0 cursor-pointer items-center justify-center text-ink-2 transition-colors hover:bg-hover-2 hover:text-ink',
          compact ? 'size-6 rounded-[var(--r-xs)]' : 'size-7 rounded-[var(--r-sm)]',
        ].join(' ')}
      >
        <ArrowDownToLine className="size-3.5" />
        {totalCount > 0 && (
          <span
            aria-hidden="true"
            className={[
              'absolute size-1.5 rounded-full bg-accent-strong',
              compact ? 'top-0.5 right-0.5' : 'top-1 right-1',
            ].join(' ')}
          />
        )}
      </button>

      {open &&
        pos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={popRef}
            style={pos}
            role="dialog"
            data-slot="unified-updates-popover"
            aria-label={t('updates.centerTitle')}
            className="hx-reveal z-[75] max-h-[420px] overflow-y-auto rounded-[var(--r-panel)] bg-surface p-3.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="mb-3 flex items-center justify-between border-b border-line-soft pb-2">
              <div className="flex items-center gap-2">
                <span className="text-[13px] font-semibold text-ink">{t('updates.centerTitle')}</span>
                <span className="inline-flex items-center gap-1 rounded-full bg-inset px-1.5 py-0.5 font-mono text-[10.5px] text-ink-2 ring-1 ring-line">
                  {totalCount}
                </span>
              </div>
              <button
                type="button"
                aria-label={t('common.close')}
                onClick={() => setOpen(false)}
                className="cursor-pointer rounded p-1 text-ink-3 hover:bg-hover hover:text-ink"
              >
                <X className="size-3.5" />
              </button>
            </div>

            <div className="flex flex-col gap-3">
              <div className="rounded-[var(--r-sm)] bg-inset p-2.5">
                <div className="flex items-center justify-between gap-2 text-[12px]">
                  <span className="font-medium text-ink">
                    Hexagon {upgradeStatus?.current_version ?? '0.2.0'}
                  </span>
                  <button
                    type="button"
                    onClick={() => {
                      setOpen(false)
                      openSettingsOnTab('diagnostics')
                    }}
                    className="cursor-pointer text-[11px] font-medium text-accent-ink hover:underline"
                  >
                    {t('updates.viewDetails')}
                  </button>
                </div>
                <p className="mt-1 text-[11px] text-ink-3">{t('updates.appSafeRestoreHint')}</p>
              </div>

              <div className="flex flex-col gap-2">
                <div className="flex items-center justify-between text-[11px] font-semibold text-ink-3">
                  <span>{t('updates.enginesSection')}</span>
                  <button
                    type="button"
                    onClick={() => void refreshBackendUpdates(null)}
                    className="cursor-pointer text-accent-ink hover:underline"
                  >
                    {t('common.refresh')}
                  </button>
                </div>
                {pendingBackendUpdates.length === 0 ? (
                  <div className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[11.5px] text-ink-3">
                    {t('updates.allEnginesUpToDate')}
                  </div>
                ) : (
                  pendingBackendUpdates.map((upd) => {
                    const plan = backendUpdatePlans[upd.backend_id]
                    const b = backends.find((x) => x.backend_id === upd.backend_id)
                    return (
                      <div key={upd.backend_id} className="rounded-[var(--r-sm)] bg-inset p-2.5">
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-2">
                            <ProviderIcon
                              iconKey={iconKeyForBackendStatus(b ?? { backend_id: upd.backend_id })}
                              size={20}
                            />
                            <div className="min-w-0">
                              <div className="truncate text-[12px] font-semibold text-ink">
                                {b?.display_name ?? upd.backend_id}
                              </div>
                              <div className="font-mono text-[10.5px] text-ink-3">
                                v{upd.installed_version ?? '?'} → v{upd.latest_version ?? '?'}
                              </div>
                            </div>
                          </div>
                          {!plan ? (
                            <Button size="xs" variant="default" onClick={() => void prepareBackendUpdate(upd.backend_id)}>
                              {t('updates.prepareBtn')}
                            </Button>
                          ) : plan.runnable ? (
                            <Button size="xs" variant="primary" onClick={() => void confirmBackendUpdate(plan)}>
                              {t('updates.installNow')}
                            </Button>
                          ) : (
                            <Badge variant="neutral" data-update-readonly>
                              {t('updates.readOnlyNoSource')}
                            </Badge>
                          )}
                        </div>
                      </div>
                    )
                  })
                )}
              </div>
            </div>
          </div>,
          document.body,
        )}
    </>
  )
}
