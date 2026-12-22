// Wave 3 Multi-Tab Global Settings Dialog (P0-7 prototype tab order & standalone Diagnostics).
// Tab order matches prototype 1:1: providers -> voice -> connectors -> mcp -> skills -> permissions -> general -> diagnostics.
import { useEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'
import { Activity, Cpu, HardDrive, Link2, Mic, Plug, Settings, Shield, Sparkles } from 'lucide-react'
import { useAppStore, type SettingsTab } from '@/store'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'
import { GeneralSettingsTab } from '@/components/settings/GeneralSettingsTab'
import { ModelProvidersTab } from '@/components/settings/ModelProvidersTab'
import { VoiceInputTab } from '@/components/settings/VoiceInputTab'
import { ConnectorsMcpSkillsTab } from '@/components/settings/ConnectorsMcpSkillsTab'
import { DiagnosticsUpdatesTab } from '@/components/settings/DiagnosticsUpdatesTab'
import { StorageMemoryPanel } from '@/components/settings/StorageMemoryPanel'
import { SystemPermissionsTab } from '@/components/settings/SystemPermissionsTab'

const NAV_ITEMS: { id: SettingsTab; labelKey: string; icon: typeof Settings }[] = [
  { id: 'providers', labelKey: 'settings.tabProviders', icon: Cpu },
  { id: 'voice', labelKey: 'settings.tabVoice', icon: Mic },
  { id: 'connectors', labelKey: 'settings.tabConnectors', icon: Link2 },
  { id: 'mcp', labelKey: 'settings.tabMcp', icon: Plug },
  { id: 'skills', labelKey: 'settings.tabSkills', icon: Sparkles },
  { id: 'permissions', labelKey: 'settings.tabPermissions', icon: Shield },
  { id: 'storage', labelKey: 'settings.tabStorage', icon: HardDrive },
  { id: 'general', labelKey: 'settings.tabGeneral', icon: Settings },
  { id: 'diagnostics', labelKey: 'settings.tabDiagnostics', icon: Activity },
]

export function GlobalSettingsDialog() {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.settingsOpen)
  const setOpen = useAppStore((s) => s.setSettingsOpen)
  const activeTab = useAppStore((s) => s.settingsActiveTab)
  const setActiveTab = useAppStore((s) => s.setSettingsActiveTab)
  const clearDebugBundleEmptyNotice = useAppStore((s) => s.clearDebugBundleEmptyNotice)
  const contentScrollRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    contentScrollRef.current?.scrollTo?.({ top: 0 })
  }, [activeTab])

  const handleOpenChange = (next: boolean) => {
    if (!next) {
      clearDebugBundleEmptyNotice()
    }
    setOpen(next)
  }

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent
        data-slot="global-settings-dialog"
        className="flex h-[min(740px,86vh)] w-[min(860px,calc(100vw-32px))] flex-col overflow-hidden p-0"
        onEscapeKeyDown={(e) => {
          const target = (e.target instanceof HTMLElement ? e.target : document.activeElement) as HTMLElement | null
          const inlineGuard = target?.closest?.('[data-inline-edit-active="true"]') as HTMLElement | null
          if (inlineGuard) {
            e.preventDefault()
            inlineGuard.dispatchEvent(new CustomEvent('hex:cancel-inline-edit', { bubbles: true }))
          }
        }}
      >
        <div className="shrink-0 border-b border-line-soft px-5 py-3.5">
          <DialogHeader>
            <DialogIcon tone="mute">
              <Icon name="settings" size={16} />
            </DialogIcon>
            <div className="min-w-0 flex-1">
              <DialogTitle>{t('settings.title')}</DialogTitle>
              <DialogDescription>{t('settings.subtitle')}</DialogDescription>
            </div>
            <IconButton
              data-dialog-close="true"
              label={t('common.close')}
              size="sm"
              onClick={() => handleOpenChange(false)}
            >
              <Icon name="close" size={14} />
            </IconButton>
          </DialogHeader>
        </div>

        {/* Conditional body mount for D40 low-memory footprint */}
        {open && (
          <div className="grid min-h-0 flex-1 grid-cols-1 overflow-hidden sm:grid-cols-[190px_1fr]">
            <nav
              aria-label={t('settings.title')}
              className="flex min-h-0 gap-1 overflow-x-auto border-b border-line-soft bg-page px-2.5 py-2 sm:flex-col sm:overflow-x-visible sm:overflow-y-auto sm:border-r sm:border-b-0 sm:py-3"
            >
              {NAV_ITEMS.map((item) => {
                const NavIcon = item.icon
                const active = activeTab === item.id
                return (
                  <button
                    key={item.id}
                    type="button"
                    data-settings-tab={item.id}
                    aria-current={active ? 'page' : undefined}
                    title={t(item.labelKey)}
                    onClick={() => setActiveTab(item.id)}
                    className={[
                      'hx-focus flex min-w-0 shrink-0 cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 py-1.5 text-left text-[12.5px] transition-colors',
                      active
                        ? 'bg-hover font-medium text-ink'
                        : 'text-ink-2 hover:bg-hover/60 hover:text-ink',
                    ].join(' ')}
                  >
                    <NavIcon className="size-3.5 shrink-0 text-ink-3" />
                    <span className="truncate">{t(item.labelKey)}</span>
                  </button>
                )
              })}
            </nav>

            <div
              ref={contentScrollRef}
              data-slot="settings-content-scroll"
              className="min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-5 py-4"
            >
              {activeTab === 'providers' && <ModelProvidersTab />}
              {activeTab === 'voice' && <VoiceInputTab />}
              {(activeTab === 'connectors' || activeTab === 'mcp' || activeTab === 'skills') && (
                <ConnectorsMcpSkillsTab mode={activeTab} />
              )}
              {activeTab === 'permissions' && <SystemPermissionsTab />}
              {activeTab === 'storage' && <StorageMemoryPanel />}
              {activeTab === 'general' && <GeneralSettingsTab />}
              {activeTab === 'diagnostics' && (
                <DiagnosticsUpdatesTab onCloseDialog={() => handleOpenChange(false)} />
              )}
            </div>
          </div>
        )}

        <div className="shrink-0 border-t border-line-soft px-5 py-3">
          <DialogFooter>
            <Button size="sm" variant="default" onClick={() => handleOpenChange(false)}>
              {t('common.close')}
            </Button>
          </DialogFooter>
        </div>
      </DialogContent>
    </Dialog>
  )
}
