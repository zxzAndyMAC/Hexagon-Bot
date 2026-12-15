// Wave 3 Multi-Tab Global Settings Dialog (D36, D37, D39, D40 modular architecture).
// Thin navigation shell (~150 lines) delegating cleanly to modular tabs under `components/settings/`.
// Default tab `'general'` renders GeneralSettingsTab + DiagnosticsUpdatesTab so all W2 debug-log
// and upgrade-status assertions remain immediately accessible without hidden-DOM hacks.
import { useTranslation } from 'react-i18next'
import { Activity, Cpu, Link2, Mic, Plug, Settings, Shield, Sparkles } from 'lucide-react'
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
import { SystemPermissionsTab } from '@/components/settings/SystemPermissionsTab'

const NAV_ITEMS: { id: SettingsTab; labelKey: string; icon: typeof Settings }[] = [
  { id: 'general', labelKey: 'settings.tabGeneral', icon: Settings },
  { id: 'permissions', labelKey: 'settings.tabPermissions', icon: Shield },
  { id: 'providers', labelKey: 'settings.tabProviders', icon: Cpu },
  { id: 'voice', labelKey: 'settings.tabVoice', icon: Mic },
  { id: 'connectors', labelKey: 'settings.tabConnectors', icon: Link2 },
  { id: 'mcp', labelKey: 'settings.tabMcp', icon: Plug },
  { id: 'skills', labelKey: 'settings.tabSkills', icon: Sparkles },
  { id: 'diagnostics', labelKey: 'settings.tabDiagnostics', icon: Activity },
]

export function GlobalSettingsDialog() {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.settingsOpen)
  const setOpen = useAppStore((s) => s.setSettingsOpen)
  const activeTab = useAppStore((s) => s.settingsActiveTab)
  const setActiveTab = useAppStore((s) => s.setSettingsActiveTab)
  const clearDebugBundleEmptyNotice = useAppStore((s) => s.clearDebugBundleEmptyNotice)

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
        className="flex max-h-[86vh] w-[min(860px,calc(100vw-32px))] flex-col overflow-hidden p-0"
      >
        <div className="border-b border-line-soft px-5 py-3.5">
          <DialogHeader>
            <DialogIcon tone="mute">
              <Icon name="settings" size={16} />
            </DialogIcon>
            <div className="min-w-0 flex-1">
              <DialogTitle>{t('settings.title')}</DialogTitle>
              <DialogDescription>{t('settings.subtitle')}</DialogDescription>
            </div>
            <IconButton label={t('common.close')} size="sm" onClick={() => handleOpenChange(false)}>
              <Icon name="close" size={14} />
            </IconButton>
          </DialogHeader>
        </div>

        {/* Conditional body mount for D40 low-memory footprint */}
        {open && (
          <div className="grid min-h-0 flex-1 grid-cols-1 overflow-hidden sm:grid-cols-[190px_1fr]">
            <nav
              aria-label={t('settings.title')}
              className="flex gap-1 overflow-x-auto border-b border-line-soft bg-page px-2.5 py-2 sm:flex-col sm:overflow-x-visible sm:overflow-y-auto sm:border-r sm:border-b-0 sm:py-3"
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
                    onClick={() => setActiveTab(item.id)}
                    className={[
                      'hx-focus flex shrink-0 cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 py-1.5 text-left text-[12.5px] transition-colors',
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

            <div className="min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-5 py-4">
              {activeTab === 'general' && (
                <div className="flex min-w-0 flex-col gap-4">
                  <GeneralSettingsTab />
                  <DiagnosticsUpdatesTab onCloseDialog={() => handleOpenChange(false)} />
                </div>
              )}
              {activeTab === 'permissions' && <SystemPermissionsTab />}
              {activeTab === 'providers' && <ModelProvidersTab />}
              {activeTab === 'voice' && <VoiceInputTab />}
              {(activeTab === 'connectors' || activeTab === 'mcp' || activeTab === 'skills') && (
                <ConnectorsMcpSkillsTab mode={activeTab} />
              )}
              {activeTab === 'diagnostics' && (
                <DiagnosticsUpdatesTab onCloseDialog={() => handleOpenChange(false)} />
              )}
            </div>
          </div>
        )}

        <div className="border-t border-line-soft px-5 py-3">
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
