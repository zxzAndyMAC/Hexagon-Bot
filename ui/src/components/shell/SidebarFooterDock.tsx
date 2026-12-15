// D34 + D37 Ultra-Compact 1-Row Sidebar Footer Dock:
// ~tok/s pill w/ 5h/7d Quota HoverCard + Keep Awake toggle + PTY + Settings + Quick Menu (7-Language Picker).
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { Check, Coffee, Globe, Languages, MoreHorizontal, ShieldAlert } from 'lucide-react'
import type { KeepAwakeMode } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { bindingFor } from '@/keymap'
import { LOCALE_LABELS, SUPPORTED, setLang, type Locale } from '@/i18n'
import { iconKeyForBackend } from '@/providerIcons'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { ShortcutKbd } from '@/components/ui/kbd'
import {
  classifyLocalSpendStage,
  formatQuotaResetUtc,
  localSpendStageLabelKey,
  partitionQuotaWindows,
} from '@/lib/quotaWindows'
import { computeUpwardPopoverStyle } from './popoverPosition'

type FooterMenuKind = 'quota' | 'awake' | 'quick' | null

export function SidebarFooterDock({ collapsed }: { collapsed: boolean }) {
  const { t, i18n } = useTranslation()
  const clientMode = useAppStore((s) => s.client.mode)
  const backends = useAppStore((s) => s.backends)
  const usageMicroCard = useAppStore((s) => s.usageMicroCard)
  const quotaWindows = useAppStore((s) => s.quotaWindows)
  const keepAwakeState = useAppStore((s) => s.keepAwakeState)
  const setKeepAwakeMode = useAppStore((s) => s.setKeepAwakeMode)
  const debugLoggingEnabled = useAppStore((s) => Boolean(s.debugLogStatus?.enabled))
  const ptyDrawerOpen = useAppStore((s) => s.ptyDrawerOpen)
  const togglePtyDrawer = useAppStore((s) => s.togglePtyDrawer)
  const settingsOpen = useAppStore((s) => s.settingsOpen)
  const setSettingsOpen = useAppStore((s) => s.setSettingsOpen)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const setCommandPaletteOpen = useAppStore((s) => s.setCommandPaletteOpen)
  const toggleBrowserSidecar = useAppStore((s) => s.toggleBrowserSidecar)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const themePref = useAppStore((s) => s.themePref)
  const setThemePref = useAppStore((s) => s.setThemePref)

  const [openMenu, setOpenMenu] = useState<FooterMenuKind>(null)
  const [langSubOpen, setLangSubOpen] = useState(false)
  const [pos, setPos] = useState<CSSProperties | null>(null)
  const quotaRef = useRef<HTMLButtonElement | null>(null)
  const awakeRef = useRef<HTMLButtonElement | null>(null)
  const quickRef = useRef<HTMLButtonElement | null>(null)
  const popRef = useRef<HTMLDivElement | null>(null)

  useLayoutEffect(() => {
    if (!openMenu) return
    const update = () => {
      if (openMenu === 'quota') setPos(computeUpwardPopoverStyle(quotaRef.current, 320))
      else if (openMenu === 'awake') setPos(computeUpwardPopoverStyle(awakeRef.current, 244))
      else if (openMenu === 'quick') setPos(computeUpwardPopoverStyle(quickRef.current, 232))
    }
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [openMenu])

  useEffect(() => {
    if (!openMenu) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOpenMenu(null)
        setLangSubOpen(false)
      }
    }
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node
      if (
        popRef.current?.contains(target) ||
        quotaRef.current?.contains(target) ||
        awakeRef.current?.contains(target) ||
        quickRef.current?.contains(target)
      ) {
        return
      }
      setOpenMenu(null)
      setLangSubOpen(false)
    }
    window.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [openMenu])

  const isEstimated = usageMicroCard?.measurement_source === 'estimated'
  const tokPerSec =
    usageMicroCard?.live_tok_per_sec != null
      ? `${isEstimated ? '~' : ''}${usageMicroCard.live_tok_per_sec.toFixed(1)} tok/s`
      : t('sidebar.usageCardIdle')
  const awakeMode: KeepAwakeMode = keepAwakeState?.mode ?? 'auto_while_active'
  const awakeActive = Boolean(keepAwakeState?.active_assertion || awakeMode === 'always_on')
  const quotaBarTone = (pct: number) => (pct <= 10 ? 'bg-red' : pct <= 20 ? 'bg-orange' : 'bg-ink/70')
  const { vendorWindows, globalSpendWarn } = partitionQuotaWindows(quotaWindows)
  const globalSpendStage = globalSpendWarn ? classifyLocalSpendStage(globalSpendWarn.window_id) : null
  const globalSpendReset =
    globalSpendWarn?.reset_at_ms != null ? formatQuotaResetUtc(globalSpendWarn.reset_at_ms) : ''

  const cycleTheme = () => {
    const order = ['light', 'dark', 'system'] as const
    const idx = order.indexOf(themePref === 'night' ? 'dark' : themePref)
    setThemePref(order[(idx + 1) % order.length])
  }

  const toggleMenu = (kind: Exclude<FooterMenuKind, null>) => {
    setLangSubOpen(false)
    setOpenMenu((cur) => (cur === kind ? null : kind))
  }

  return (
    <div className="shrink-0 border-t border-line-soft p-2">
      {debugLoggingEnabled && (
        <div className={collapsed ? 'mb-1.5 flex justify-center' : 'mb-1.5'}>
          <button
            type="button"
            data-slot="debug-log-indicator"
            aria-label={t('debugLogs.activeBadgeAria')}
            title={t('debugLogs.activeBadgeTooltip')}
            onClick={() => openSettingsOnTab('diagnostics')}
            className={[
              'hx-focus hx-press inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-full bg-orange-tint text-[11px] font-medium text-orange-ink hover:opacity-90',
              collapsed ? 'size-6 p-0' : 'h-6 w-full px-2.5',
            ].join(' ')}
          >
            <Dot tone="warn" pulse />
            <Icon name="logs" size={12} />
            {!collapsed && <span className="truncate">{t('debugLogs.activeBadge')}</span>}
          </button>
        </div>
      )}

      <div className={`flex items-center ${collapsed ? 'flex-col gap-1.5' : 'gap-1'}`}>
        {!collapsed && (
          <button
            ref={quotaRef}
            type="button"
            data-slot="usage-micro-card"
            onClick={() => toggleMenu('quota')}
            className="hx-focus flex h-7 min-w-0 flex-1 cursor-pointer items-center justify-between gap-1.5 rounded-[var(--r-sm)] bg-inset px-2 text-left text-[11px] ring-1 ring-line-soft transition-colors hover:bg-hover"
          >
            <span className="truncate font-mono font-medium text-ink tabular-nums">{tokPerSec}</span>
            <span
              data-slot="usage-micro-card-dot"
              className={`size-1.5 shrink-0 rounded-full ${globalSpendWarn ? 'bg-orange' : 'bg-ink-3'}`}
            />
          </button>
        )}

        <button
          ref={awakeRef}
          type="button"
          data-keep-awake-btn
          aria-label={t('keepAwake.title')}
          title={t('keepAwake.title')}
          onClick={() => toggleMenu('awake')}
          className={[
            'hx-focus relative inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-sm)] transition-colors',
            awakeActive
              ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
              : 'text-ink-3 hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          <Coffee className="size-3.5" />
          {awakeActive && (
            <span aria-hidden="true" className="absolute right-1 bottom-1 size-[5px] rounded-full bg-ink" />
          )}
        </button>

        <IconButton
          label={t('pty.openButton')}
          size="sm"
          on={ptyDrawerOpen}
          data-toggle-pty-btn
          onClick={togglePtyDrawer}
        >
          <Icon name="terminal" size={14} />
        </IconButton>

        <IconButton
          label={t('settings.open')}
          action="openSettings"
          size="sm"
          on={settingsOpen}
          data-open-settings-btn
          onClick={() => setSettingsOpen(true)}
        >
          <Icon name="settings" size={14} />
        </IconButton>

        <button
          ref={quickRef}
          type="button"
          data-quick-menu-btn
          aria-label={t('sidebar.quickMenu')}
          title={t('sidebar.quickMenu')}
          onClick={() => toggleMenu('quick')}
          className={[
            'hx-focus inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-sm)] text-ink-2 transition-colors',
            openMenu === 'quick' ? 'bg-hover-2 text-ink' : 'hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          <MoreHorizontal className="size-4" />
        </button>
      </div>

      {openMenu === 'quota' &&
        pos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={popRef}
            style={pos}
            data-slot="quota-hover-card"
            className="hx-reveal z-[75] max-h-[calc(100vh-24px)] overflow-y-auto rounded-[var(--r-panel)] bg-surface p-3.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="mb-2.5 flex items-center justify-between">
              <span className="font-mono text-[13px] font-semibold tabular-nums text-ink">{tokPerSec}</span>
              <button
                type="button"
                onClick={() => {
                  setOpenMenu(null)
                  setActiveView('usage')
                }}
                className="cursor-pointer text-[11px] font-medium text-accent-ink hover:underline"
              >
                {t('quota.viewDashboard')} →
              </button>
            </div>
            {globalSpendWarn && globalSpendStage && (
              <div
                data-slot="global-spend-soft-warn"
                data-spend-stage={globalSpendStage}
                className="mb-2 rounded-[var(--r-sm)] bg-orange-tint p-2.5 text-orange-ink ring-1 ring-line-soft"
              >
                <div className="flex items-start justify-between gap-2">
                  <span className="flex min-w-0 items-center gap-1.5 text-[11.5px] font-semibold">
                    <ShieldAlert className="size-3.5 shrink-0" aria-hidden="true" />
                    <span className="truncate">{t('quota.localSpendWarnTitle')}</span>
                  </span>
                  <Badge variant="warn" className="shrink-0">
                    {t(localSpendStageLabelKey(globalSpendStage))}
                  </Badge>
                </div>
                <p className="mt-1 text-[11px] leading-snug text-ink-2">{t('quota.localSpendWarnDesc')}</p>
                <div className="mt-1.5 flex flex-wrap items-center justify-between gap-1.5 text-[10.5px] text-ink-2">
                  <span>{t('quota.trust.local_ledger')}</span>
                  {globalSpendReset && (
                    <span className="font-mono tabular-nums">
                      {t('quota.localSpendResetAt', { time: globalSpendReset })}
                    </span>
                  )}
                </div>
              </div>
            )}
            {vendorWindows.length === 0 ? (
              <div
                data-quota-empty-honest
                className="rounded-[var(--r-sm)] bg-inset px-3 py-3 text-[11.5px] leading-relaxed text-ink-2 ring-1 ring-line-soft"
              >
                {clientMode === 'tauri' ? t('quota.noAuthoritativeSamples') : t('quota.noSamplesYet')}
              </div>
            ) : (
              <div className="flex flex-col gap-2">
                {vendorWindows.map((w) => {
                  const pct = w.remaining_bps != null ? Math.round(w.remaining_bps / 100) : null
                  const backend = backends.find((b) => b.backend_id === w.backend_id)
                  return (
                    <div key={`${w.backend_id ?? 'global'}:${w.window_id}`} className="rounded-[var(--r-sm)] bg-inset p-2.5">
                      <div className="mb-1 flex items-center justify-between gap-2 text-[11.5px]">
                        <span className="flex min-w-0 items-center gap-1.5 font-medium text-ink">
                          <ProviderIcon
                            iconKey={iconKeyForBackend(w.backend_id ?? undefined, backend?.product_icon_key, backend?.brand_key)}
                            size={16}
                          />
                          <span className="truncate">{backend?.display_name ?? w.pool_ref}</span>
                        </span>
                        <span className="shrink-0 font-mono text-[10px] text-ink-3">{w.window_id}</span>
                      </div>
                      {pct != null && (
                        <>
                          <div className="mb-1 flex items-center justify-between text-[10.5px] text-ink-2">
                            <span>{t(`quota.trust.${w.trust_tier}`)}</span>
                            <span className="font-mono tabular-nums text-ink">{pct}%</span>
                          </div>
                          <div className="h-1.5 w-full overflow-hidden rounded-full bg-hover-2">
                            <div className={`h-full rounded-full ${quotaBarTone(pct)}`} style={{ width: `${pct}%` }} />
                          </div>
                        </>
                      )}
                    </div>
                  )
                })}
              </div>
            )}
          </div>,
          document.body,
        )}

      {openMenu === 'awake' &&
        pos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={popRef}
            style={pos}
            role="menu"
            data-slot="keep-awake-popover"
            className="hx-reveal z-[75] rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="px-2 py-1 text-[10.5px] font-semibold text-ink-3">{t('keepAwake.title')}</div>
            {(
              [
                { mode: 'auto_while_active', labelKey: 'keepAwake.modeAuto', descKey: 'keepAwake.descAuto' },
                { mode: 'always_on', labelKey: 'keepAwake.modeAlways', descKey: 'keepAwake.descAlways' },
                { mode: 'off', labelKey: 'keepAwake.modeOff', descKey: 'keepAwake.descOff' },
              ] as { mode: KeepAwakeMode; labelKey: string; descKey: string }[]
            ).map((opt) => (
              <button
                key={opt.mode}
                type="button"
                role="menuitemradio"
                aria-checked={awakeMode === opt.mode}
                data-keep-awake-option={opt.mode}
                onClick={() => {
                  void setKeepAwakeMode(opt.mode)
                  setOpenMenu(null)
                }}
                className={[
                  'flex w-full cursor-pointer items-start justify-between gap-2 rounded-[7px] px-2 py-1.5 text-left transition-colors',
                  awakeMode === opt.mode ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                ].join(' ')}
              >
                <div className="min-w-0">
                  <div className="text-[12px] font-medium">{t(opt.labelKey)}</div>
                  <div className="text-[10.5px] text-ink-3">{t(opt.descKey)}</div>
                </div>
                {awakeMode === opt.mode && <Check className="mt-0.5 size-3.5 shrink-0 text-accent-ink" />}
              </button>
            ))}
          </div>,
          document.body,
        )}

      {openMenu === 'quick' &&
        pos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={popRef}
            style={pos}
            role="menu"
            data-slot="sidebar-quick-menu"
            className="hx-reveal z-[75] rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setOpenMenu(null)
                setCommandPaletteOpen(true)
              }}
              className="flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
            >
              <span className="flex items-center gap-2">
                <Icon name="search" size={13} />
                {t('sidebar.commandPalette')}
              </span>
              <ShortcutKbd binding={bindingFor('commandPalette')} />
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setOpenMenu(null)
                toggleBrowserSidecar()
              }}
              className="flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
            >
              <span className="flex items-center gap-2">
                <Globe className="size-3.5" />
                {t('workbench.toggleRight')}
              </span>
              <ShortcutKbd binding={bindingFor('toggleBrowserSidecar')} />
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={cycleTheme}
              className="flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
            >
              <span className="flex items-center gap-2">
                <Icon
                  name={themePref === 'light' ? 'sun' : themePref === 'dark' || themePref === 'night' ? 'moon' : 'computer'}
                  size={13}
                />
                {t('theme.label')}
              </span>
              <span className="text-[11px] text-ink-3">{t(`theme.${themePref === 'night' ? 'dark' : themePref}`)}</span>
            </button>

            <div className="my-1 border-t border-line-soft" />

            <button
              type="button"
              role="menuitem"
              data-quick-lang-toggle
              onClick={() => setLangSubOpen((v) => !v)}
              className="flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
            >
              <span className="flex items-center gap-2">
                <Languages className="size-3.5" />
                {t('lang.label')}
              </span>
              <span className="text-[11px] text-ink-3">
                {LOCALE_LABELS[(i18n.language as Locale) || 'en'] ?? i18n.language}
              </span>
            </button>
            {langSubOpen && (
              <div className="mt-1 flex flex-col gap-0.5 rounded-[7px] bg-inset p-1" data-quick-lang-list>
                {SUPPORTED.map((loc) => {
                  const active = i18n.language === loc
                  return (
                    <button
                      key={loc}
                      type="button"
                      data-lang-option={loc}
                      onClick={() => {
                        void setLang(loc)
                        setOpenMenu(null)
                        setLangSubOpen(false)
                      }}
                      className={[
                        'flex w-full cursor-pointer items-center justify-between rounded-[6px] px-2 py-1 text-[11.5px]',
                        active ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                      ].join(' ')}
                    >
                      <span>{LOCALE_LABELS[loc]}</span>
                      {active && <Check className="size-3 text-accent-ink" />}
                    </button>
                  )
                })}
              </div>
            )}
          </div>,
          document.body,
        )}
    </div>
  )
}
