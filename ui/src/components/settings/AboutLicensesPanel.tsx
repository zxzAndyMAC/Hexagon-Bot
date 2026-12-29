// Wave 3.4A About & Lazy-Loaded Open Source Notices Panel for Settings -> Diagnostics & Updates.
// Strictly zero mount/startup fetch: `loadThirdPartyNotices` is invoked ONLY when the user clicks "Open Source Notices".
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, Copy, FileText } from 'lucide-react'
import { useAppStore } from '@/store'
import { APP_VERSION } from '@/lib/appVersion'
import type { AppUpdateChannel } from '@/storeW3'
import { toastOk } from '@/toast'
import { HexagonLogo } from '@/components/ui/HexagonLogo'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { StyledSelect } from '@/components/ui/native-select'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'

const BUILD_SHA_SHORT = (import.meta.env.VITE_BUILD_SHA as string | undefined)?.slice(0, 7) || 'dev'

export function AboutLicensesPanel() {
  const { t } = useTranslation()
  const upgradeStatus = useAppStore((s) => s.upgradeStatus)
  const appUpdateChannel = useAppStore((s) => s.appUpdateChannel)
  const setAppUpdateChannel = useAppStore((s) => s.setAppUpdateChannel)
  const thirdPartyNotices = useAppStore((s) => s.thirdPartyNotices)
  const thirdPartyNoticesLoading = useAppStore((s) => s.thirdPartyNoticesLoading)
  const thirdPartyNoticesError = useAppStore((s) => s.thirdPartyNoticesError)
  const loadThirdPartyNotices = useAppStore((s) => s.loadThirdPartyNotices)

  const [noticesOpen, setNoticesOpen] = useState(false)
  const [copiedSha, setCopiedSha] = useState(false)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(
    () => () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    },
    [],
  )

  const version = upgradeStatus?.current_version ?? APP_VERSION

  const handleCopySha = () => {
    void navigator.clipboard?.writeText(BUILD_SHA_SHORT).catch(() => {})
    setCopiedSha(true)
    toastOk(t('about.shaCopied'))
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    copyTimerRef.current = setTimeout(() => {
      copyTimerRef.current = null
      setCopiedSha(false)
    }, 1_500)
  }

  const handleOpenNotices = () => {
    setNoticesOpen(true)
    void loadThirdPartyNotices()
  }

  return (
    <>
      <section
        data-slot="about-licenses-panel"
        aria-label={t('about.title')}
        className="flex flex-wrap items-center justify-between gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div className="flex min-w-0 flex-wrap items-center gap-2 text-[12.5px]">
          <HexagonLogo size={20} className="shrink-0" />
          <span className="font-semibold text-ink">Hexagon v{version}</span>
          <span className="inline-flex items-center gap-1 rounded-full bg-inset px-2 py-0.5 font-mono text-[11px] tabular-nums text-ink-2 ring-1 ring-line-soft">
            <span data-about-build-sha>{BUILD_SHA_SHORT}</span>
            <button
              type="button"
              data-about-copy-sha-btn
              aria-label={t('about.copySha')}
              title={t('about.copySha')}
              onClick={handleCopySha}
              className="hx-focus inline-flex cursor-pointer items-center text-ink-3 hover:text-ink"
            >
              {copiedSha ? <Check className="size-3" /> : <Copy className="size-3" />}
            </button>
          </span>
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-2">
          <div className="w-[120px]">
            <StyledSelect
              aria-label={t('updates.channel')}
              data-about-channel-select
              size="xs"
              value={appUpdateChannel}
              onValueChange={(v) => setAppUpdateChannel(v as AppUpdateChannel)}
              options={[
                { value: 'stable', label: t('updates.channelStable') },
                { value: 'beta', label: t('updates.channelBeta') },
                { value: 'nightly', label: t('updates.channelNightly') },
              ]}
            />
          </div>

          <Button
            size="xs"
            variant="default"
            data-open-notices-btn
            onClick={handleOpenNotices}
          >
            <FileText className="size-3" />
            <span className="truncate">{t('about.openSourceNoticesBtn')}</span>
          </Button>
        </div>
      </section>

      <Dialog open={noticesOpen} onOpenChange={setNoticesOpen}>
        <DialogContent
          data-slot="third-party-notices-dialog"
          className="flex max-h-[80vh] w-[min(600px,calc(100vw-32px))] flex-col overflow-hidden p-0"
        >
          <div className="border-b border-line-soft px-5 py-3.5">
            <DialogHeader>
              <DialogIcon tone="mute">
                <FileText className="size-4" />
              </DialogIcon>
              <div className="min-w-0 flex-1">
                <DialogTitle>{t('about.noticesDialogTitle')}</DialogTitle>
                <DialogDescription>{t('about.noticesDialogDesc')}</DialogDescription>
              </div>
              <IconButton label={t('common.close')} size="sm" onClick={() => setNoticesOpen(false)}>
                ×
              </IconButton>
            </DialogHeader>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4 text-[12px]">
            {thirdPartyNoticesLoading ? (
              <div className="py-6 text-center text-ink-3">{t('common.loading')}</div>
            ) : thirdPartyNoticesError ? (
              <div className="rounded-[var(--r-sm)] border-l-2 border-l-[var(--red)] bg-inset p-3 text-ink-2">
                {thirdPartyNoticesError}
              </div>
            ) : thirdPartyNotices ? (
              <div className="flex flex-col gap-4">
                <div>
                  <h4 className="mb-1.5 text-[12px] font-semibold text-ink">
                    {t('about.rustCratesHeading', { count: thirdPartyNotices.rust_crates.length })}
                  </h4>
                  <div className="divide-y divide-line-soft rounded-[var(--r-sm)] bg-inset ring-1 ring-line-soft">
                    {thirdPartyNotices.rust_crates.map((pkg) => (
                      <div key={`rust:${pkg.name}:${pkg.version}`} className="flex items-center justify-between gap-2 px-3 py-1.5">
                        <span className="min-w-0 truncate font-mono text-ink">
                          {pkg.name} <span className="text-ink-3">{pkg.version}</span>
                        </span>
                        <span className="shrink-0 font-mono text-[11px] text-ink-2">{pkg.license}</span>
                      </div>
                    ))}
                  </div>
                </div>

                <div>
                  <h4 className="mb-1.5 text-[12px] font-semibold text-ink">
                    {t('about.npmPackagesHeading', { count: thirdPartyNotices.npm_packages.length })}
                  </h4>
                  <div className="divide-y divide-line-soft rounded-[var(--r-sm)] bg-inset ring-1 ring-line-soft">
                    {thirdPartyNotices.npm_packages.map((pkg) => (
                      <div key={`npm:${pkg.name}:${pkg.version}`} className="flex items-center justify-between gap-2 px-3 py-1.5">
                        <span className="min-w-0 truncate font-mono text-ink">
                          {pkg.name} <span className="text-ink-3">{pkg.version}</span>
                        </span>
                        <span className="shrink-0 font-mono text-[11px] text-ink-2">{pkg.license}</span>
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            ) : null}
          </div>

          <div className="border-t border-line-soft px-5 py-3">
            <DialogFooter>
              <Button size="sm" variant="default" onClick={() => setNoticesOpen(false)}>
                {t('common.close')}
              </Button>
            </DialogFooter>
          </div>
        </DialogContent>
      </Dialog>
    </>
  )
}
