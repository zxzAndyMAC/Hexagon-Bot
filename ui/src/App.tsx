// Root Hexagon v2 application component.
// Wires global keyboard shortcuts (with IME guard, modal guard, and macOS Tauri pauseCua dedupe),
// bootstraps HexClient, and renders the 3+1 AppShell + active main view.
import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { useAppStore } from './store'
import { resolveActiveWorkspaceScopeId } from './stores/ideWorkspaceSlice'
import { bindingFor, isComposingEvent, isMac, matches, shouldExpandIdeSearchOnShortcut } from './keymap'
import { isMacDesktopTauri } from './transport'
import { AppShell } from './components/shell/AppShell'
import { ChatView } from './components/views/ChatView'
import { NeedsYouView } from './components/views/NeedsYouView'
import { ProjectsView } from './components/views/ProjectsView'
import { BotsGroupsView } from './components/views/BotsGroupsView'
import { EnginesUsageView } from './components/views/EnginesUsageView'
import { HiringDrawer } from './components/hiring/HiringDrawer'
import { InlineError } from './components/ui/inline-error'
import { Button } from './components/ui/button'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'

export function App({ autoBootstrap = true, macOverride }: { autoBootstrap?: boolean; macOverride?: boolean }) {
  const { t } = useTranslation()
  const activeView = useAppStore((s) => s.activeView)
  const connectionError = useAppStore((s) => s.connectionError)
  const hostAlert = useAppStore((s) => s.hostAlert)
  const clearHostAlert = useAppStore((s) => s.clearHostAlert)
  const bootstrap = useAppStore((s) => s.bootstrap)

  useEffect(() => {
    if (!autoBootstrap) return
    void bootstrap()
  }, [autoBootstrap, bootstrap])

  useEffect(() => {
    const mac = macOverride ?? isMac
    const onKeyDown = (e: KeyboardEvent) => {
      if (isComposingEvent(e)) return
      // W2-UI-MARKDOWN-COMPOSER: Respect local handlers (e.g. composer Cmd+B / Cmd+I / Cmd+E)
      // that already consumed this keystroke so global shortcuts like toggleSidebar do not collide.
      if (e.defaultPrevented) return

      // Emergency stop CUA (shift+mod+.) works in ANY focus/modal state.
      // Locked with W1B-DESKTOP (msg_0ddba6755512): on macOS Tauri desktop runtime,
      // the desktop shell globally owns Shift+Cmd+. so UI avoids duplicate command dispatch.
      if (matches(e, bindingFor('pauseCua'), mac)) {
        if (isMacDesktopTauri(mac)) return
        e.preventDefault()
        void useAppStore.getState().emergencyStopCua()
        return
      }

      if (matches(e, bindingFor('commandPalette'), mac)) {
        e.preventDefault()
        const cur = useAppStore.getState().commandPaletteOpen
        useAppStore.getState().setCommandPaletteOpen(!cur)
        return
      }

      if (matches(e, bindingFor('searchHistory'), mac)) {
        e.preventDefault()
        const st = useAppStore.getState()
        const hasGlobalModal =
          st.commandPaletteOpen ||
          st.searchModalOpen ||
          st.settingsOpen ||
          Boolean(
            document.querySelector(
              '[data-slot="dialog-overlay"]:not([data-state="closed"]), [data-slot="alert-dialog-overlay"]:not([data-state="closed"]), [data-slot="dialog-content"], [data-slot="alert-dialog-content"], [aria-modal="true"], [data-slot="ide-drop-conflict-modal"], [data-slot="ide-trash-confirm-modal"]',
            ),
          )
        const activeTab =
          st.workbenchTabs.find((tb) => tb.id === st.activeWorkbenchTabId) ?? st.workbenchTabs[0] ?? null
        if (
          !st.searchModalOpen &&
          shouldExpandIdeSearchOnShortcut(document.activeElement, hasGlobalModal, {
            sidecarOpen: st.sidecarOpen,
            activeWorkbenchTabKind: activeTab?.kind ?? null,
            hasWorkspaceScope: Boolean(resolveActiveWorkspaceScopeId(st)),
          })
        ) {
          st.requestIdeWorkspaceSearch()
          return
        }
        st.setSearchModalOpen(!st.searchModalOpen)
        return
      }

      if (matches(e, bindingFor('openSettings'), mac)) {
        e.preventDefault()
        const cur = useAppStore.getState().settingsOpen
        useAppStore.getState().setSettingsOpen(!cur)
        return
      }

      // Skip workspace navigation shortcuts when a modal dialog is open.
      if (
        document.querySelector(
          '[data-slot="dialog-overlay"]:not([data-state="closed"]), [data-slot="alert-dialog-overlay"]:not([data-state="closed"]), [data-slot="dialog-content"], [data-slot="alert-dialog-content"], [aria-modal="true"], [data-slot="ide-drop-conflict-modal"], [data-slot="ide-trash-confirm-modal"]',
        )
      ) {
        return
      }

      const s = useAppStore.getState()
      if (matches(e, bindingFor('newChat'), mac)) {
        e.preventDefault()
        void s.createNewSession()
      } else if (matches(e, bindingFor('viewChat'), mac)) {
        e.preventDefault()
        s.setActiveView('chat')
      } else if (matches(e, bindingFor('viewBots'), mac)) {
        e.preventDefault()
        s.setActiveView('bots')
      } else if (matches(e, bindingFor('viewUsage'), mac)) {
        e.preventDefault()
        s.setActiveView('usage')
      } else if (matches(e, bindingFor('toggleSidebar'), mac)) {
        e.preventDefault()
        s.toggleSidebar()
      } else if (matches(e, bindingFor('toggleBrowserSidecar'), mac)) {
        e.preventDefault()
        s.toggleBrowserSidecar()
      } else if (matches(e, bindingFor('toggleSidecarFullWidth'), mac)) {
        e.preventDefault()
        s.toggleSidecarFullWidth()
      } else if (matches(e, bindingFor('focusMode'), mac)) {
        e.preventDefault()
        s.toggleFocusMode()
      } else if (matches(e, bindingFor('aiCreateBotOrGroup'), mac)) {
        e.preventDefault()
        s.setActiveView('bots')
        setTimeout(() => {
          document.getElementById('ai-compose-input')?.focus()
        }, 0)
      } else if (matches(e, bindingFor('toggleElementAnnotate'), mac)) {
        e.preventDefault()
        s.toggleBrowserAnnotateMode()
      } else if (matches(e, bindingFor('ideToggleTree'), mac)) {
        if (s.commandPaletteOpen || s.searchModalOpen || s.settingsOpen) return
        e.preventDefault()
        s.toggleIdeFileTree()
      } else if (matches(e, bindingFor('ideQuickOpen'), mac)) {
        if (s.commandPaletteOpen || s.searchModalOpen || s.settingsOpen) return
        if (!resolveActiveWorkspaceScopeId(s)) return
        e.preventDefault()
        const activeTab =
          s.workbenchTabs.find((tb) => tb.id === s.activeWorkbenchTabId) ?? s.workbenchTabs[0] ?? null
        if (!s.sidecarOpen || activeTab?.kind !== 'ide') {
          s.openWorkbenchTab('ide')
        }
        s.requestIdeQuickOpen()
      } else if (matches(e, bindingFor('toggleDevTools'), mac)) {
        e.preventDefault()
        s.toggleBrowserDevTools()
      } else if (matches(e, bindingFor('unifiedThreads'), mac)) {
        e.preventDefault()
        s.setUnifiedThreadsOpen(!s.unifiedThreadsOpen)
      }
    }

    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [macOverride])

  const connectionErrorMessage = connectionError ? formatProtocolErrorMessage(connectionError) : ''
  const hostAlertMessage = hostAlert ? formatProtocolErrorMessage(hostAlert.error) : ''

  return (
    <AppShell macOverride={macOverride}>
      <div role="status" aria-live="assertive" className="sr-only" data-host-alert-live>
        {hostAlertMessage}
      </div>
      {connectionError && (
        <div className="shrink-0 px-6 pt-3">
          <InlineError
            title={connectionErrorMessage}
            code={connectionError.code}
            details={connectionError.details}
            onRetry={() => void bootstrap()}
            retryLabel={t('common.retry')}
          />
        </div>
      )}
      {hostAlert && (
        <div className="shrink-0 px-6 pt-3">
          <InlineError
            data-slot="host-alert"
            title={hostAlertMessage}
            code={hostAlert.error.code}
            details={hostAlert.error.details}
            actions={
              <Button size="xs" variant="ghost" onClick={clearHostAlert}>
                {t('common.close')}
              </Button>
            }
          />
        </div>
      )}
      {activeView === 'chat' && <ChatView macOverride={macOverride} />}
      {activeView === 'needs-you' && <NeedsYouView />}
      {activeView === 'projects' && <ProjectsView />}
      {activeView === 'bots' && <BotsGroupsView />}
      {activeView === 'hiring' && <HiringDrawer />}
      {activeView === 'usage' && <EnginesUsageView />}
    </AppShell>
  )
}

export default App
