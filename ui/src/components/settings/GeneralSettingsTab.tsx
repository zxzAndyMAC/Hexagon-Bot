// D41-P0 / Supplement §2.2 General Settings Tab (backed by authoritative AppSettings).
// - Appearance, 7-Language StyledSelect, D2 Autonomy Tier (>= L2 native-routed)
// - Send Shortcut Mode SelectableOptionCard
// - Spend & Loop Guardrails with monospace `USD` input suffix (NEVER expose `micro_usd`)
// - Desktop Behavior & Whitelisted External Editor/Terminal (StyledSelect dropdowns only)
// - Keyboard Shortcut Cheat Sheet, D37 neutral CLI & Notifications status pills.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Bell, Download, Keyboard, Lock, Monitor, Moon, Shield, Sun, Terminal } from 'lucide-react'
import type { AutonomyTier, SendShortcutMode } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { ACTIONS, bindingFor, formatBinding } from '@/keymap'
import { LOCALE_LABELS, SUPPORTED, setLang, type Locale } from '@/i18n'
import { formatMicroUsdToUsdInput, parseMaxToolSteps, parseUsdToMicroUsd } from '@/transport'
import { SelectableOptionCard } from '@/components/ui/SelectableOptionCard'
import { StyledSelect } from '@/components/ui/native-select'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import { Kbd } from '@/components/ui/kbd'
import { EpochPolicyCard } from '@/components/chat/EpochPolicyCard'
import { toastError, toastOk } from '@/toast'

const AUTONOMY_TIERS: { id: AutonomyTier; titleKey: string; descKey: string }[] = [
  { id: 'l0', titleKey: 'autonomy.l0Title', descKey: 'autonomy.l0Desc' },
  { id: 'l1', titleKey: 'autonomy.l1Title', descKey: 'autonomy.l1Desc' },
  { id: 'l2', titleKey: 'autonomy.l2Title', descKey: 'autonomy.l2Desc' },
  { id: 'l3', titleKey: 'autonomy.l3Title', descKey: 'autonomy.l3Desc' },
]

const EXTERNAL_EDITORS = [
  { value: '', labelKey: 'settings.externalAuto' },
  { value: 'cursor', label: 'Cursor' },
  { value: 'zed', label: 'Zed' },
  { value: 'vscode', label: 'VS Code' },
] as const

const EXTERNAL_TERMINALS = [
  { value: '', labelKey: 'settings.externalAuto' },
  { value: 'ghostty', label: 'Ghostty' },
  { value: 'iterm2', label: 'iTerm2' },
  { value: 'terminal', label: 'Terminal' },
] as const

export function GeneralSettingsTab() {
  const { t, i18n } = useTranslation()
  const themePref = useAppStore((s) => s.themePref)
  const setThemePref = useAppStore((s) => s.setThemePref)
  const appSettings = useAppStore((s) => s.appSettings)
  const appSettingsSaving = useAppStore((s) => s.appSettingsSaving)
  const refreshAppSettings = useAppStore((s) => s.refreshAppSettings)
  const updateAppSettings = useAppStore((s) => s.updateAppSettings)
  const cliStatus = useAppStore((s) => s.cliStatus)
  const refreshCliStatus = useAppStore((s) => s.refreshCliStatus)
  const installCli = useAppStore((s) => s.installCli)
  const notificationsEnabled = useAppStore((s) => s.notificationsEnabled)
  const enableNotifications = useAppStore((s) => s.enableNotifications)
  const setEcosystemImportOpen = useAppStore((s) => s.setEcosystemImportOpen)
  const globalContextEpochPolicy = useAppStore((s) => s.globalContextEpochPolicy)
  const refreshContextEpochPolicy = useAppStore((s) => s.refreshContextEpochPolicy)
  const setContextEpochPolicy = useAppStore((s) => s.setContextEpochPolicy)
  const [epochPolicySaving, setEpochPolicySaving] = useState(false)

  const [installingCli, setInstallingCli] = useState(false)
  const [enablingNotif, setEnablingNotif] = useState(false)
  const [dailyWarnStr, setDailyWarnStr] = useState(() =>
    formatMicroUsdToUsdInput(appSettings.spend_guardrails?.daily_warn_micro_usd),
  )
  const [dailyCapStr, setDailyCapStr] = useState(() =>
    formatMicroUsdToUsdInput(appSettings.spend_guardrails?.daily_hard_cap_micro_usd),
  )
  const [monthlyCapStr, setMonthlyCapStr] = useState(() =>
    formatMicroUsdToUsdInput(appSettings.spend_guardrails?.monthly_hard_cap_micro_usd),
  )
  const [maxStepsStr, setMaxStepsStr] = useState(() =>
    String(appSettings.spend_guardrails?.max_tool_steps_per_turn ?? 32),
  )
  const [loopBreaker, setLoopBreaker] = useState(
    () => appSettings.spend_guardrails?.group_loop_breaker_enabled ?? true,
  )
  const [syncedGuardrails, setSyncedGuardrails] = useState(appSettings.spend_guardrails)

  if (syncedGuardrails !== appSettings.spend_guardrails) {
    setSyncedGuardrails(appSettings.spend_guardrails)
    const g = appSettings.spend_guardrails
    setDailyWarnStr(formatMicroUsdToUsdInput(g?.daily_warn_micro_usd))
    setDailyCapStr(formatMicroUsdToUsdInput(g?.daily_hard_cap_micro_usd))
    setMonthlyCapStr(formatMicroUsdToUsdInput(g?.monthly_hard_cap_micro_usd))
    setMaxStepsStr(String(g?.max_tool_steps_per_turn ?? 32))
    setLoopBreaker(g?.group_loop_breaker_enabled ?? true)
  }

  useEffect(() => {
    void refreshCliStatus()
    void refreshAppSettings()
    void refreshContextEpochPolicy(null)
  }, [refreshCliStatus, refreshAppSettings, refreshContextEpochPolicy])

  const normalizedTheme = themePref === 'night' ? 'dark' : themePref
  const autonomyLevel: AutonomyTier = appSettings.default_autonomy_tier ?? 'l1'
  const sendMode: SendShortcutMode = appSettings.send_shortcut_mode ?? 'enter'

  const handleSaveGuardrails = async () => {
    const dailyWarn = parseUsdToMicroUsd(dailyWarnStr)
    const dailyCap = parseUsdToMicroUsd(dailyCapStr)
    const monthlyCap = parseUsdToMicroUsd(monthlyCapStr)
    const maxSteps = parseMaxToolSteps(maxStepsStr)
    if (dailyWarn === undefined || dailyCap === undefined || monthlyCap === undefined) {
      toastError(t('settings.guardrailsInvalidUsd'))
      return
    }
    if (maxSteps === undefined) {
      toastError(t('settings.guardrailsInvalidSteps'))
      return
    }
    const updated = await updateAppSettings({
      spend_guardrails: {
        daily_warn_micro_usd: dailyWarn,
        daily_hard_cap_micro_usd: dailyCap,
        monthly_hard_cap_micro_usd: monthlyCap,
        max_tool_steps_per_turn: maxSteps,
        group_loop_breaker_enabled: loopBreaker,
      },
    })
    if (updated) {
      toastOk(t('settings.savedToast'))
    }
  }

  return (
    <div className="flex min-w-0 flex-col gap-4" data-slot="general-settings-tab">
      {/* Appearance & Language */}
      <section className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-[13.5px] font-semibold text-ink">{t('theme.label')}</h3>
          <div className="flex items-center gap-2">
            <span className="text-[12px] text-ink-2">{t('lang.label')}</span>
            <div className="w-[144px]">
              <StyledSelect
                aria-label={t('lang.label')}
                size="xs"
                value={(i18n.language as Locale) || 'en'}
                onValueChange={(v) => void setLang(v as Locale)}
                options={SUPPORTED.map((loc) => ({ value: loc, label: LOCALE_LABELS[loc] }))}
              />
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

      {/* D2 Default Autonomy Tier (l0..l3 -> UpdateAppSettings; >= L2 via hex_native_command) */}
      <section
        data-slot="autonomy-tier-section"
        className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div>
          <h3 className="text-[13.5px] font-semibold text-ink">{t('autonomy.title')}</h3>
          <p className="mt-0.5 text-[11.5px] text-ink-2">{t('autonomy.subtitle')}</p>
        </div>
        <div className="grid grid-cols-2 gap-2">
          {AUTONOMY_TIERS.map((tier) => (
            <SelectableOptionCard
              key={tier.id}
              selected={autonomyLevel === tier.id}
              onClick={() => void updateAppSettings({ default_autonomy_tier: tier.id })}
              title={t(tier.titleKey)}
              description={t(tier.descKey)}
              compact
            />
          ))}
        </div>
      </section>

      {/* D77 v1.1 Honest Read-Only D59 Execution Security Mode Status Card */}
      <section
        data-slot="native-execution-mode-section"
        data-execution-mode-readonly="true"
        data-active-mode="tier2_local_login_direct"
        className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="min-w-0 flex-1">
            <h3 className="text-[13.5px] font-semibold text-ink">{t('settings.nativeExecModeTitle')}</h3>
            <p className="mt-0.5 text-[11.5px] text-ink-2">{t('settings.nativeExecModeSubtitle')}</p>
          </div>
          <Badge variant="neutral" data-execution-mode-lock-badge>
            <Lock className="size-3 text-ink-2" aria-hidden />
            {t('settings.nativeExecModeLockedBadge')}
          </Badge>
        </div>
        <div className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset px-3 py-2.5 shadow-[inset_0_0_0_1px_var(--line-soft)]">
          <div className="flex flex-wrap items-center gap-2">
            <Badge variant="ok" data-execution-mode-active-badge>
              <Dot tone="on" />
              {t('settings.nativeExecModeDirectTitle')}
            </Badge>
          </div>
          <p className="text-[11.5px] leading-relaxed text-ink-2">
            {t('settings.nativeExecModeDirectDesc')}
          </p>
          <p
            data-native-exec-unbound-isolation
            className="text-[11.5px] leading-relaxed text-ink-2"
          >
            {t('settings.nativeExecModeUnboundIsolationNote')}
          </p>
          <p className="text-[11.5px] leading-relaxed text-ink-2">
            {t('settings.nativeExecModeApiGuide')}
          </p>
        </div>
      </section>

      {/* Composer Send Shortcut Mode (Enter vs Mod+Enter) */}
      <section
        data-slot="send-shortcut-section"
        className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <h3 className="text-[13.5px] font-semibold text-ink">{t('settings.sendKeyTitle')}</h3>
        <div className="grid grid-cols-2 gap-2">
          <SelectableOptionCard
            compact
            selected={sendMode === 'enter'}
            onClick={() => void updateAppSettings({ send_shortcut_mode: 'enter' })}
            title={t('settings.sendKeyEnter')}
            description={t('settings.sendKeyEnterDesc')}
            data-send-mode-option="enter"
          />
          <SelectableOptionCard
            compact
            selected={sendMode === 'cmd_enter'}
            onClick={() => void updateAppSettings({ send_shortcut_mode: 'cmd_enter' })}
            title={t('settings.sendKeyCmdEnter')}
            description={t('settings.sendKeyCmdEnterDesc')}
            data-send-mode-option="cmd_enter"
          />
        </div>
      </section>

      {/* V38-DELTA-UI-EPOCH Global Default 3-Lever Context Management Policy (0 new top-level tab) */}
      <section
        data-slot="context-epoch-policy-section"
        className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div>
          <h3 className="text-[13.5px] font-semibold text-ink">{t('contextSegment.settingsSectionTitle')}</h3>
          <p className="mt-0.5 text-[11.5px] text-ink-2">{t('contextSegment.settingsSectionDesc')}</p>
        </div>
        <EpochPolicyCard
          policy={globalContextEpochPolicy}
          mode="global"
          saving={epochPolicySaving}
          onSave={async (next) => {
            setEpochPolicySaving(true)
            try {
              const ok = await setContextEpochPolicy(null, next)
              if (ok) toastOk(t('settings.savedToast'))
              return ok
            } finally {
              setEpochPolicySaving(false)
            }
          }}
        />
      </section>

      {/* Spend & Execution Loop Guardrails (USD suffix inside inputs; NEVER expose micro_usd) */}
      <section
        data-slot="spend-guardrails-section"
        className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div className="flex items-center gap-2">
          <Shield className="size-4 text-ink-2" />
          <div>
            <h3 className="text-[13.5px] font-semibold text-ink">{t('settings.guardrailsTitle')}</h3>
            <p className="text-[11.5px] text-ink-2">{t('settings.guardrailsDesc')}</p>
          </div>
        </div>

        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
          <label className="flex flex-col gap-1 text-[11.5px] text-ink-2">
            <span>{t('settings.dailyWarnUsd')}</span>
            <Input
              value={dailyWarnStr}
              onChange={(e) => setDailyWarnStr(e.target.value)}
              placeholder={t('settings.unlimitedPlaceholder')}
              aria-label={t('settings.dailyWarnUsd')}
              data-guardrail-daily-warn
              trailing={<span className="font-mono text-[11px] text-ink-3">USD</span>}
              className="h-8 font-mono text-[12px] tabular-nums"
            />
          </label>
          <label className="flex flex-col gap-1 text-[11.5px] text-ink-2">
            <span>{t('settings.dailyHardCapUsd')}</span>
            <Input
              value={dailyCapStr}
              onChange={(e) => setDailyCapStr(e.target.value)}
              placeholder={t('settings.unlimitedPlaceholder')}
              aria-label={t('settings.dailyHardCapUsd')}
              data-guardrail-daily-cap
              trailing={<span className="font-mono text-[11px] text-ink-3">USD</span>}
              className="h-8 font-mono text-[12px] tabular-nums"
            />
          </label>
          <label className="flex flex-col gap-1 text-[11.5px] text-ink-2">
            <span>{t('settings.monthlyHardCapUsd')}</span>
            <Input
              value={monthlyCapStr}
              onChange={(e) => setMonthlyCapStr(e.target.value)}
              placeholder={t('settings.unlimitedPlaceholder')}
              aria-label={t('settings.monthlyHardCapUsd')}
              data-guardrail-monthly-cap
              trailing={<span className="font-mono text-[11px] text-ink-3">USD</span>}
              className="h-8 font-mono text-[12px] tabular-nums"
            />
          </label>
          <label className="flex flex-col gap-1 text-[11.5px] text-ink-2">
            <span>{t('settings.maxToolSteps')}</span>
            <Input
              value={maxStepsStr}
              onChange={(e) => setMaxStepsStr(e.target.value)}
              aria-label={t('settings.maxToolSteps')}
              data-guardrail-max-steps
              trailing={<span className="font-mono text-[11px] text-ink-3">1–200</span>}
              className="h-8 font-mono text-[12px] tabular-nums"
            />
          </label>
        </div>

        <div className="divide-y divide-line-soft overflow-hidden rounded-[var(--r-sm)] bg-inset shadow-[inset_0_0_0_1px_var(--line-soft)]">
          <label className="flex min-h-[42px] items-center justify-between gap-2 px-3 py-2 text-[12px] text-ink">
            <span>{t('settings.groupLoopBreaker')}</span>
            <Switch
              checked={loopBreaker}
              aria-label={t('settings.groupLoopBreaker')}
              data-guardrail-loop-breaker
              onCheckedChange={setLoopBreaker}
            />
          </label>
          <label className="flex min-h-[42px] items-center justify-between gap-2 px-3 py-2 text-[12px] text-ink">
            <span>{t('settings.hookSha256Verify')}</span>
            <Switch
              checked={appSettings.require_hook_sha256_verification ?? true}
              aria-label={t('settings.hookSha256Verify')}
              data-safety-hook-verify
              onCheckedChange={(v) => void updateAppSettings({ require_hook_sha256_verification: v })}
            />
          </label>
          <label className="flex min-h-[42px] items-center justify-between gap-2 px-3 py-2 text-[12px] text-ink">
            <span>{t('settings.antiPoisoningGuard')}</span>
            <Switch
              checked={appSettings.anti_poisoning_guard_enabled ?? true}
              aria-label={t('settings.antiPoisoningGuard')}
              data-safety-anti-poison
              onCheckedChange={(v) => void updateAppSettings({ anti_poisoning_guard_enabled: v })}
            />
          </label>
        </div>

        <div className="flex justify-end">
          <Button
            size="xs"
            variant="primary"
            loading={appSettingsSaving}
            data-guardrails-save-btn
            onClick={() => void handleSaveGuardrails()}
          >
            {t('settings.saveGuardrailsBtn')}
          </Button>
        </div>
      </section>

      {/* Desktop Behavior & External Tools (StyledSelect dropdowns only) */}
      <section
        data-slot="desktop-behavior-section"
        className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <h3 className="text-[13.5px] font-semibold text-ink">{t('settings.desktopBehaviorTitle')}</h3>
        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
          <label className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink">
            <span>{t('settings.closeToTray')}</span>
            <Switch
              checked={appSettings.close_to_tray ?? true}
              aria-label={t('settings.closeToTray')}
              data-setting-close-to-tray
              onCheckedChange={(v) => void updateAppSettings({ close_to_tray: v })}
            />
          </label>
          <label className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink">
            <span>{t('settings.launchAtLogin')}</span>
            <Switch
              checked={appSettings.launch_at_login ?? false}
              aria-label={t('settings.launchAtLogin')}
              data-setting-launch-at-login
              onCheckedChange={(v) => void updateAppSettings({ launch_at_login: v })}
            />
          </label>
          <div className="flex flex-col gap-1">
            <span className="text-[11.5px] text-ink-2">{t('settings.preferredEditor')}</span>
            <StyledSelect
              aria-label={t('settings.preferredEditor')}
              data-setting-preferred-editor
              size="sm"
              value={appSettings.preferred_editor ?? ''}
              onValueChange={(v) => {
                void updateAppSettings({
                  preferred_editor: v ? { op: 'set', value: v } : { op: 'clear' },
                })
              }}
              options={EXTERNAL_EDITORS.map((opt) => ({
                value: opt.value,
                label: 'labelKey' in opt ? t(opt.labelKey) : opt.label,
              }))}
            />
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-[11.5px] text-ink-2">{t('settings.preferredTerminal')}</span>
            <StyledSelect
              aria-label={t('settings.preferredTerminal')}
              data-setting-preferred-terminal
              size="sm"
              value={appSettings.preferred_terminal ?? ''}
              onValueChange={(v) => {
                void updateAppSettings({
                  preferred_terminal: v ? { op: 'set', value: v } : { op: 'clear' },
                })
              }}
              options={EXTERNAL_TERMINALS.map((opt) => ({
                value: opt.value,
                label: 'labelKey' in opt ? t(opt.labelKey) : opt.label,
              }))}
            />
          </div>
        </div>
        <div className="flex items-center justify-between gap-2 border-t border-line-soft pt-2.5 text-[12px]">
          <span className="truncate text-ink-2">{t('ecosystem.generalQuickDesc')}</span>
          <Button
            size="xs"
            variant="default"
            data-general-ecosystem-import-btn
            onClick={() => setEcosystemImportOpen(true)}
          >
            <Download className="size-3" />
            <span className="truncate">{t('ecosystem.importTriggerBtn')}</span>
          </Button>
        </div>
      </section>

      {/* Keyboard Shortcut Cheat Sheet */}
      <section
        data-slot="shortcuts-cheatsheet-section"
        className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div className="flex items-center gap-2">
          <Keyboard className="size-4 text-ink-2" />
          <h3 className="text-[13.5px] font-semibold text-ink">{t('settings.shortcutsTitle')}</h3>
        </div>
        <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
          {ACTIONS.map((a) => (
            <div
              key={a.id}
              className="flex items-center justify-between gap-2 rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11.5px]"
            >
              <span className="truncate text-ink-2">{t(a.labelKey)}</span>
              <Kbd>{formatBinding(bindingFor(a.id))}</Kbd>
            </div>
          ))}
        </div>
      </section>

      {/* Desktop CLI & System Notifications (D37 neutral dot pills) */}
      <section data-slot="desktop-integrations-section" className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
        <div className="flex flex-col justify-between gap-2.5 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]">
          <div className="flex items-start justify-between gap-2">
            <div className="flex items-center gap-2">
              <Terminal className="size-4 text-ink-2" />
              <span className="text-[13px] font-semibold text-ink">{t('settings.cliTitle')}</span>
            </div>
            <Badge variant="neutral" data-cli-status={cliStatus}>
              <Dot
                tone={
                  cliStatus === 'installed' ? 'on' : cliStatus === 'blocked' ? 'warn' : 'off'
                }
              />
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
              onClick={async () => {
                setInstallingCli(true)
                try {
                  await installCli()
                } finally {
                  setInstallingCli(false)
                }
              }}
            >
              {cliStatus === 'installed' ? t('settings.cliReinstall') : t('settings.cliInstallBtn')}
            </Button>
          </div>
        </div>

        <div className="flex flex-col justify-between gap-2.5 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]">
          <div className="flex items-start justify-between gap-2">
            <div className="flex items-center gap-2">
              <Bell className="size-4 text-ink-2" />
              <span className="text-[13px] font-semibold text-ink">{t('settings.notificationsTitle')}</span>
            </div>
            <Badge
              variant="neutral"
              data-notifications-status={notificationsEnabled ? 'enabled' : 'disabled'}
            >
              <Dot tone={notificationsEnabled ? 'on' : 'off'} />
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
              onClick={async () => {
                setEnablingNotif(true)
                try {
                  await enableNotifications()
                } finally {
                  setEnablingNotif(false)
                }
              }}
            >
              {notificationsEnabled
                ? t('settings.notificationsEnabledBtn')
                : t('settings.notificationsEnableBtn')}
            </Button>
          </div>
        </div>
      </section>
    </div>
  )
}
