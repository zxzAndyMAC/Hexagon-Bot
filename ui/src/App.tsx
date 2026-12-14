// Root Hexagon v2 application component.
// Wires global keyboard shortcuts (with IME guard, modal guard, and macOS Tauri pauseCua dedupe),
// bootstraps HexClient, and renders the 3+1 AppShell + active main view.
import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { useAppStore } from './store'
import { bindingFor, isComposingEvent, isMac, matches } from './keymap'
import { isMacDesktopTauri } from './transport'
import { AppShell } from './components/shell/AppShell'
import { ChatView } from './components/views/ChatView'
import { BotsGroupsView } from './components/views/BotsGroupsView'
import { EnginesUsageView } from './components/views/EnginesUsageView'
import { InlineError } from './components/ui/inline-error'

export function App({ autoBootstrap = true, macOverride }: { autoBootstrap?: boolean; macOverride?: boolean }) {
  const { t } = useTranslation()
  const activeView = useAppStore((s) => s.activeView)
  const connectionError = useAppStore((s) => s.connectionError)
  const bootstrap = useAppStore((s) => s.bootstrap)

  useEffect(() => {
    if (!autoBootstrap) return
    void bootstrap()
  }, [autoBootstrap, bootstrap])

  useEffect(() => {
    const mac = macOverride ?? isMac
    const onKeyDown = (e: KeyboardEvent) => {
      if (isComposingEvent(e)) return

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

      // Skip workspace navigation shortcuts when a modal dialog is open.
      if (document.querySelector('[data-slot="dialog-content"], [data-slot="alert-dialog-content"]')) {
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
      } else if (matches(e, bindingFor('toggleDevTools'), mac)) {
        e.preventDefault()
        s.toggleBrowserDevTools()
      }
    }

    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [macOverride])

  return (
    <AppShell>
      {connectionError && (
        <div className="shrink-0 px-6 pt-3">
          <InlineError
            title={connectionError.message}
            code={connectionError.code}
            onRetry={() => void bootstrap()}
            retryLabel={t('common.retry')}
          />
        </div>
      )}
      {activeView === 'chat' && <ChatView />}
      {activeView === 'bots' && <BotsGroupsView />}
      {activeView === 'usage' && <EnginesUsageView />}
    </AppShell>
  )
}

export default App
