// General Settings Tab: Appearance (D39-2 SelectableOptionCard), 7-Language Picker,
// D2 Autonomy Level (l0..l3), real `hex_cli_status({})` / `hex_install_cli({})` & `hex_enable_notifications({})`.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Bell, Monitor, Moon, Sun, Terminal } from 'lucide-react'
import type { AutonomyTier } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { LOCALE_LABELS, SUPPORTED, setLang, type Locale } from '@/i18n'
import { SelectableOptionCard } from '@/components/ui/SelectableOptionCard'
import { NativeSelect } from '@/components/ui/native-select'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'

const AUTONOMY_TIERS: { id: AutonomyTier; titleKey: string; descKey: string }[] = [
  { id: 'l0', titleKey: 'autonomy.l0Title', descKey: 'autonomy.l0Desc' },
  { id: 'l1', titleKey: 'autonomy.l1Title', descKey: 'autonomy.l1Desc' },
  { id: 'l2', titleKey: 'autonomy.l2Title', descKey: 'autonomy.l2Desc' },
  { id: 'l3', titleKey: 'autonomy.l3Title', descKey: 'autonomy.l3Desc' },
]

export function GeneralSettingsTab() {
  const { t, i18n } = useTranslation()
  const themePref = useAppStore((s) => s.themePref)
  const setThemePref = useAppStore((s) => s.setThemePref)
  const autonomyLevel = useAppStore((s) => s.autonomyLevel)
  const setAutonomyLevel = useAppStore((s) => s.setAutonomyLevel)
  const cliStatus = useAppStore((s) => s.cliStatus)
  const refreshCliStatus = useAppStore((s) => s.refreshCliStatus)
  const installCli = useAppStore((s) => s.installCli)
  const notificationsEnabled = useAppStore((s) => s.notificationsEnabled)
  const enableNotifications = useAppStore((s) => s.enableNotifications)

  const [installingCli, setInstallingCli] = useState(false)
  const [enablingNotif, setEnablingNotif] = useState(false)

  useEffect(() => {
    void refreshCliStatus()
  }, [refreshCliStatus])

  const normalizedTheme = themePref === 'night' ? 'dark' : themePref

  const handleInstallCli = async () => {
    setInstallingCli(true)
    try {
      await installCli()
    } finally {
      setInstallingCli(false)
    }
  }

  const handleEnableNotifications = async () => {
    setEnablingNotif(true)
    try {
      await enableNotifications()
    } finally {
      setEnablingNotif(false)
    }
  }

  return (
    <div className="flex min-w-0 flex-col gap-4" data-slot="general-settings-tab">
      {/* Appearance (D39-2 unified SelectableOptionCard) */}
      <section className="flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-[13px] font-semibold text-ink">{t('theme.label')}</h3>
          <div className="flex items-center gap-2">
            <span className="text-[12px] text-ink-2">{t('lang.label')}</span>
            <div className="w-[128px]">
              <NativeSelect
                aria-label={t('lang.label')}
                value={(i18n.language as Locale) || 'en'}
                onChange={(e) => void setLang(e.target.value as Locale)}
                className="h-7 px-2 text-[12px]"
              >
                {SUPPORTED.map((loc) => (
                  <option key={loc} value={loc}>
                    {LOCALE_LABELS[loc]}
                  </option>
                ))}
              </NativeSelect>
            </div>
          </div>
        </div>
        <div className="grid grid-cols-3 gap-2">
          <SelectableOptionCard
            selected={normalizedTheme === 'light'}
            onClick={() => setThemePref('light')}
            icon={<Sun className="size-3.5" />}
            title={t('theme.light')}
            compact
          />
          <SelectableOptionCard
            selected={normalizedTheme === 'dark'}
            onClick={() => setThemePref('dark')}
            icon={<Moon className="size-3.5" />}
            title={t('theme.dark')}
            compact
          />
          <SelectableOptionCard
            selected={normalizedTheme === 'system'}
            onClick={() => setThemePref('system')}
            icon={<Monitor className="size-3.5" />}
            title={t('theme.system')}
            compact
          />
        </div>
      </section>

      {/* D2 Autonomy Tier (l0..l3 via SelectableOptionCard) */}
      <section
        data-slot="autonomy-tier-section"
        className="flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]"
      >
        <div>
          <h3 className="text-[13px] font-semibold text-ink">{t('autonomy.title')}</h3>
          <p className="mt-0.5 text-[11.5px] text-ink-2">{t('autonomy.subtitle')}</p>
        </div>
        <div className="grid grid-cols-2 gap-2">
          {AUTONOMY_TIERS.map((tier) => (
            <SelectableOptionCard
              key={tier.id}
              selected={autonomyLevel === tier.id}
              onClick={() => setAutonomyLevel(tier.id)}
              title={t(tier.titleKey)}
              description={t(tier.descKey)}
              compact
            />
          ))}
        </div>
      </section>

      {/* Desktop CLI & System Notifications (Strict honest status — never fabricates CLI install) */}
      <section
        data-slot="desktop-integrations-section"
        className="grid grid-cols-1 gap-2.5 sm:grid-cols-2"
      >
        <div className="flex flex-col justify-between gap-2.5 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]">
          <div className="flex items-start justify-between gap-2">
            <div className="flex items-center gap-2">
              <Terminal className="size-4 text-ink-2" />
              <span className="text-[13px] font-semibold text-ink">{t('settings.cliTitle')}</span>
            </div>
            <Badge
              variant={cliStatus === 'installed' ? 'ok' : cliStatus === 'blocked' ? 'warn' : 'neutral'}
              data-cli-status={cliStatus}
            >
              {cliStatus === 'installed'
                ? t('settings.cliInstalled')
                : cliStatus === 'available'
                  ? t('settings.cliNotInstalled')
                  : cliStatus === 'blocked'
                    ? t('settings.cliBlocked')
                    : t('settings.cliUnavailable')}
            </Badge>
          </div>
          <p className="text-[11.5px] leading-relaxed text-ink-2">
            {cliStatus === 'installed'
              ? t('settings.cliInstalledDesc')
              : cliStatus === 'unavailable'
                ? t('settings.cliUnavailableDesc')
                : cliStatus === 'blocked'
                  ? t('settings.cliBlockedDesc')
                  : t('settings.cliInstallDesc')}
          </p>
          <div>
            <Button
              size="xs"
              variant="default"
              loading={installingCli}
              disabled={cliStatus === 'unavailable' || cliStatus === 'blocked'}
              data-install-cli-btn
              onClick={() => void handleInstallCli()}
            >
              {cliStatus === 'installed' ? t('settings.cliReinstall') : t('settings.cliInstallBtn')}
            </Button>
          </div>
        </div>

        <div className="flex flex-col justify-between gap-2.5 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]">
          <div className="flex items-start justify-between gap-2">
            <div className="flex items-center gap-2">
              <Bell className="size-4 text-ink-2" />
              <span className="text-[13px] font-semibold text-ink">{t('settings.notificationsTitle')}</span>
            </div>
            <Badge
              variant={notificationsEnabled ? 'ok' : 'neutral'}
              data-notifications-status={notificationsEnabled ? 'enabled' : 'disabled'}
            >
              {notificationsEnabled ? t('settings.notificationsOn') : t('settings.notificationsOff')}
            </Badge>
          </div>
          <p className="text-[11.5px] leading-relaxed text-ink-2">{t('settings.notificationsDesc')}</p>
          <div>
            <Button
              size="xs"
              variant="default"
              loading={enablingNotif}
              disabled={notificationsEnabled}
              data-enable-notifications-btn
              onClick={() => void handleEnableNotifications()}
            >
              {notificationsEnabled ? t('settings.notificationsEnabledBtn') : t('settings.notificationsEnableBtn')}
            </Button>
          </div>
        </div>
      </section>
    </div>
  )
}
