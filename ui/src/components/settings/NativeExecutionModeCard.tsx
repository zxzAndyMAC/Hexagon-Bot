// D58 UX §2.1 Native Execution Mode selector card (Tier 2 local login direct vs Tier 1 zero-net relay).
// Reuses D39-2 SelectableOptionCard in a 2-col grid; 0 new OKLCH tokens; D51 vendor-agnostic copy via i18n.
import { useTranslation } from 'react-i18next'
import { Shield, ShieldCheck, ShieldOff } from 'lucide-react'
import type { NativeExecutionMode } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { Badge } from '@/components/ui/badge'
import { SelectableOptionCard } from '@/components/ui/SelectableOptionCard'

export function NativeExecutionModeCard() {
  const { t } = useTranslation()
  const mode: NativeExecutionMode = useAppStore(
    (s) => s.appSettings.native_execution_mode ?? 'tier1_zero_net_relay',
  )
  const saving = useAppStore((s) => s.appSettingsSaving)
  const updateAppSettings = useAppStore((s) => s.updateAppSettings)

  const handleSelect = (nextMode: NativeExecutionMode) => {
    if (saving || nextMode === mode) return
    void updateAppSettings({ native_execution_mode: nextMode })
  }

  return (
    <section
      data-slot="native-execution-mode-section"
      data-native-execution-mode={mode}
      className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
    >
      <div className="flex items-center gap-2">
        <Shield className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
        <div className="min-w-0">
          <h3 className="text-[13.5px] font-semibold text-ink">
            {t('permissions.nativeModeTitle')}
          </h3>
          <p className="text-[11.5px] text-ink-2">
            {t('permissions.nativeModeSubtitle')}
          </p>
        </div>
      </div>

      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
        <SelectableOptionCard
          data-native-mode-card="tier2_local_login_direct"
          selected={mode === 'tier2_local_login_direct'}
          disabled={saving}
          onClick={() => handleSelect('tier2_local_login_direct')}
          icon={<ShieldCheck className="size-4" aria-hidden="true" />}
          title={t('permissions.nativeModeTier2Title')}
          badge={<Badge variant="neutral">{t('permissions.nativeModeTier2Badge')}</Badge>}
          description={t('permissions.nativeModeTier2Desc')}
        />

        <SelectableOptionCard
          data-native-mode-card="tier1_zero_net_relay"
          selected={mode === 'tier1_zero_net_relay'}
          disabled={saving}
          onClick={() => handleSelect('tier1_zero_net_relay')}
          icon={<ShieldOff className="size-4" aria-hidden="true" />}
          title={t('permissions.nativeModeTier1Title')}
          badge={<Badge variant="neutral">{t('permissions.nativeModeTier1Badge')}</Badge>}
          description={t('permissions.nativeModeTier1Desc')}
        />
      </div>

      {mode === 'tier2_local_login_direct' && (
        <div
          role="status"
          data-slot="native-mode-tier2-notice"
          className="rounded-[var(--r-sm)] border-l-2 border-[var(--orange)] bg-inset px-3 py-2 text-[12px] leading-relaxed text-ink-2"
        >
          {t('permissions.nativeModeTier2Notice')}
        </div>
      )}
    </section>
  )
}
