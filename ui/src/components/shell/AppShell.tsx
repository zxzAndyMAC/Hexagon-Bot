// Three-pane zero-ceremony AppShell (interaction.md §2):
// - Left Sidebar (240px default, 200-340px resizable, snaps to 56px icon rail, mod+B)
// - Center Workspace (min-width 480px) hosting Views 1/2/3
// - Right On-Demand Non-Preemptive Sidecar (closed by default, alt+mod+B, mod+\ full-width) hosting View 4
// - Floating Non-Preemptive CUA Status Capsule
import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { useAppStore, type MainView } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { bindingFor, formatBinding } from '@/keymap'
import {
  SIDEBAR_COLLAPSED_WIDTH,
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_LIMITS,
  SIDECAR_DEFAULT_WIDTH,
  SIDECAR_MIN_WIDTH,
} from '@/layout'
import { Icon, type IconName } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import { Dot } from '@/components/ui/dot'
import { Progress } from '@/components/ui/progress'
import { ResizeHandle } from '@/components/ui/resize-handle'
import { ShortcutKbd } from '@/components/ui/kbd'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { CuaStatusCapsule } from '@/components/views/CuaStatusCapsule'
import { ScmHookApprovalDialog } from '@/components/views/WorktreeGitHubPanel'
import { Badge } from '@/components/ui/badge'
import { CommandPalette } from './CommandPalette'
import { GlobalSettingsDialog } from './GlobalSettingsDialog'
import { PtyDrawer } from './PtyDrawer'

const NAV_ITEMS: { id: MainView; icon: IconName; labelKey: string; action: 'viewChat' | 'viewBots' | 'viewUsage' }[] = [
  { id: 'chat', icon: 'message', labelKey: 'sidebar.navChat', action: 'viewChat' },
  { id: 'bots', icon: 'bot', labelKey: 'sidebar.navBots', action: 'viewBots' },
  { id: 'usage', icon: 'chart-column', labelKey: 'sidebar.navUsage', action: 'viewUsage' },
]

export function AppShell({ children }: { children: ReactNode }) {
  const { t } = useTranslation()
  const activeView = useAppStore((s) => s.activeView)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const sidebarWidth = useAppStore((s) => s.sidebarWidth)
  const setSidebarWidth = useAppStore((s) => s.setSidebarWidth)
  const sidebarCollapsed = useAppStore((s) => s.sidebarCollapsed)
  const toggleSidebar = useAppStore((s) => s.toggleSidebar)
  const setSidebarCollapsed = useAppStore((s) => s.setSidebarCollapsed)
  const sidecarOpen = useAppStore((s) => s.sidecarOpen)
  const sidecarWidth = useAppStore((s) => s.sidecarWidth)
  const setSidecarWidth = useAppStore((s) => s.setSidecarWidth)
  const sidecarFullWidth = useAppStore((s) => s.sidecarFullWidth)
  const toggleBrowserSidecar = useAppStore((s) => s.toggleBrowserSidecar)
  const toggleSidecarFullWidth = useAppStore((s) => s.toggleSidecarFullWidth)
  const focusMode = useAppStore((s) => s.focusMode)
  const setCommandPaletteOpen = useAppStore((s) => s.setCommandPaletteOpen)
  const settingsOpen = useAppStore((s) => s.settingsOpen)
  const setSettingsOpen = useAppStore((s) => s.setSettingsOpen)
  const debugLoggingEnabled = useAppStore((s) => Boolean(s.debugLogStatus?.enabled))
  const cuaAnnouncement = useAppStore((s) => s.cuaAnnouncement)

  const sessions = useAppStore((s) => s.sessions)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const sessionSearch = useAppStore((s) => s.sessionSearch)
  const setSessionSearch = useAppStore((s) => s.setSessionSearch)
  const selectSession = useAppStore((s) => s.selectSession)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const usageMicroCard = useAppStore((s) => s.usageMicroCard)
  const themePref = useAppStore((s) => s.themePref)
  const setThemePref = useAppStore((s) => s.setThemePref)
  const ptyDrawerOpen = useAppStore((s) => s.ptyDrawerOpen)
  const togglePtyDrawer = useAppStore((s) => s.togglePtyDrawer)
  const recoveryQueue = useAppStore((s) => s.recoveryQueue)
  const resolvingCheckpointKey = useAppStore((s) => s.resolvingCheckpointKey)
  const resolveRecoveryCheckpoint = useAppStore((s) => s.resolveRecoveryCheckpoint)

  const unresolvedCheckpoints = (recoveryQueue?.entries ?? []).filter(
    (entry) => entry.status !== 'completed' && entry.status !== 'cancelled' && entry.disposition.kind !== 'terminal',
  )

  const filteredSessions = sessions.filter((s) => {
    const q = sessionSearch.trim().toLowerCase()
    if (!q) return true
    const ws =
      s.workspace.kind !== 'unbound'
        ? readableWorkspaceName(s.workspace, t('chat.workspaceBoundLabel')).toLowerCase()
        : ''
    return s.title.toLowerCase().includes(q) || ws.includes(q)
  })

  const effectiveSidebarW = sidebarCollapsed ? SIDEBAR_COLLAPSED_WIDTH : sidebarWidth
  const sidecarMax = typeof window !== 'undefined' ? Math.max(SIDECAR_MIN_WIDTH + 80, Math.round(window.innerWidth * 0.62)) : 780

  const isEstimated = usageMicroCard?.measurement_source === 'estimated'
  const tokPerSec =
    usageMicroCard?.live_tok_per_sec != null
      ? `${isEstimated ? '~' : ''}${usageMicroCard.live_tok_per_sec.toFixed(1)} tok/s`
      : t('sidebar.usageCardIdle')
  const quotaPct = usageMicroCard?.primary_remaining_percent ?? null
  const quotaTone = quotaPct != null && quotaPct <= 10 ? 'cap' : quotaPct != null && quotaPct <= 25 ? 'warn' : 'accent'

  const cycleTheme = () => {
    const order = ['light', 'dark', 'system'] as const
    const idx = order.indexOf(themePref === 'night' ? 'dark' : themePref)
    setThemePref(order[(idx + 1) % order.length])
  }

  return (
    <div
      data-slot="app-shell"
      data-focus-mode={focusMode ? '' : undefined}
      className="flex h-full w-full overflow-hidden bg-page text-ink"
    >
      {/* Left Sidebar */}
      <aside
        data-slot="sidebar"
        data-collapsed={sidebarCollapsed ? 'true' : 'false'}
        aria-label={t('app.name')}
        style={{ width: effectiveSidebarW }}
        className="flex h-full shrink-0 flex-col bg-sidebar select-none"
      >
        {/* P1-1: Native macOS Overlay titlebar traffic-light safe area (36px drag strip) */}
        <div
          data-tauri-drag-region=""
          data-slot="macos-titlebar-safe-area"
          aria-hidden="true"
          className="h-9 w-full shrink-0"
        />

        {/* Top brand + Collapse positioned cleanly below macOS traffic lights in both expanded & collapsed states */}
        <div
          data-slot="sidebar-brand-row"
          className={
            sidebarCollapsed
              ? 'flex shrink-0 flex-col items-center gap-1.5 px-2 pb-1.5'
              : 'flex h-10 shrink-0 items-center gap-2 px-2.5'
          }
        >
          <span
            className="grid size-7 shrink-0 place-items-center rounded-[var(--r-sm)] bg-ink text-page"
            aria-hidden
          >
            <Icon name="hex" size={14} />
          </span>
          {!sidebarCollapsed && (
            <span className="min-w-0 flex-1 truncate text-[13.5px] font-semibold tracking-[-.01em]">
              {t('app.name')}
            </span>
          )}
          <IconButton
            label={sidebarCollapsed ? t('sidebar.expand') : t('sidebar.collapse')}
            action="toggleSidebar"
            size="sm"
            onClick={toggleSidebar}
          >
            <Icon name={sidebarCollapsed ? 'panel-left' : 'panel-left-open'} size={15} />
          </IconButton>
        </div>

        {/* + New Chat */}
        <div className="px-2 pb-2">
          {sidebarCollapsed ? (
            <IconButton
              label={t('sidebar.newChat')}
              action="newChat"
              onClick={() => void createNewSession()}
              className="mx-auto flex"
            >
              <Icon name="plus" size={16} />
            </IconButton>
          ) : (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="sm"
                  className="w-full justify-between"
                  data-new-chat-btn
                  onClick={() => void createNewSession()}
                >
                  <span className="inline-flex items-center gap-1.5">
                    <Icon name="plus" size={14} />
                    {t('sidebar.newChat')}
                  </span>
                  <ShortcutKbd binding={bindingFor('newChat')} />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="right">
                {t('keys.newChat')} <ShortcutKbd binding={bindingFor('newChat')} />
              </TooltipContent>
            </Tooltip>
          )}
        </div>

        {/* Primary 3-view navigation */}
        <nav aria-label={t('palette.groupNavigation')} className="flex flex-col gap-0.5 px-2">
          {NAV_ITEMS.map((item) => {
            const active = activeView === item.id
            if (sidebarCollapsed) {
              return (
                <IconButton
                  key={item.id}
                  label={t(item.labelKey)}
                  action={item.action}
                  on={active}
                  data-nav-view={item.id}
                  onClick={() => setActiveView(item.id)}
                  className="mx-auto flex"
                >
                  <Icon name={item.icon} size={16} />
                </IconButton>
              )
            }
            return (
              <Tooltip key={item.id}>
                <TooltipTrigger asChild>
                  <button
                    type="button"
                    data-nav-view={item.id}
                    aria-current={active ? 'page' : undefined}
                    onClick={() => setActiveView(item.id)}
                    className={[
                      'hx-focus hx-press flex h-8 w-full cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 text-[13px] transition-colors',
                      active
                        ? 'bg-hover-2 font-medium text-ink'
                        : 'text-ink-2 hover:bg-hover hover:text-ink',
                    ].join(' ')}
                  >
                    <Icon name={item.icon} size={15} />
                    <span className="min-w-0 flex-1 truncate text-left">{t(item.labelKey)}</span>
                    <ShortcutKbd binding={bindingFor(item.action)} />
                  </button>
                </TooltipTrigger>
                <TooltipContent side="right">
                  {t(item.labelKey)} · {formatBinding(bindingFor(item.action))}
                </TooltipContent>
              </Tooltip>
            )
          })}
        </nav>

        {/* Flat searchable session history */}
        {!sidebarCollapsed && (
          <div className="mt-3 flex min-h-0 flex-1 flex-col border-t border-line-soft pt-2.5">
            <div className="px-2 pb-2">
              <Input
                value={sessionSearch}
                onChange={(e) => setSessionSearch(e.target.value)}
                placeholder={t('sidebar.searchSessions')}
                aria-label={t('sidebar.searchSessions')}
                leading={<Icon name="search" size={13} className="text-ink-3" />}
                className="h-7 text-[12px]"
              />
            </div>

            <div
              role="listbox"
              aria-label={t('palette.groupSessions')}
              className="flex-1 overflow-y-auto px-2 pb-2"
            >
              {filteredSessions.length === 0 ? (
                <div className="px-2 py-4 text-center text-[12px] text-ink-3">
                  {sessions.length === 0 ? t('sidebar.sessionsEmpty') : t('sidebar.sessionsNoMatch')}
                </div>
              ) : (
                <div className="flex flex-col gap-0.5">
                  {filteredSessions.map((sess) => {
                    const selected = activeSessionId === sess.session_id && activeView === 'chat'
                    return (
                      <button
                        key={sess.session_id}
                        type="button"
                        role="option"
                        aria-selected={selected}
                        data-session-item={sess.session_id}
                        onClick={() => {
                          setActiveView('chat')
                          void selectSession(sess.session_id)
                        }}
                        className={[
                          'hx-focus hx-press flex w-full cursor-pointer flex-col gap-0.5 rounded-[var(--r-sm)] px-2.5 py-1.5 text-left transition-colors',
                          selected ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                        ].join(' ')}
                      >
                        <div className="flex items-center gap-1.5">
                          {sess.is_running && <Dot tone="info" pulse />}
                          <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium">
                            {sess.title}
                          </span>
                          {sess.active_cua_state === 'running_background' && (
                            <span title={t('sidebar.cuaActive')} className="text-accent-ink">
                              <Icon name="computer" size={12} />
                            </span>
                          )}
                        </div>
                        {sess.workspace.kind !== 'unbound' && (
                          <div className="flex items-center gap-1 text-[11px] text-ink-3">
                            <Icon name="folder" size={11} />
                            <span className="truncate font-mono" data-sidebar-workspace-name>
                              {readableWorkspaceName(sess.workspace, t('chat.workspaceBoundLabel'))}
                            </span>
                          </div>
                        )}
                      </button>
                    )
                  })}
                </div>
              )}
            </div>
          </div>
        )}

        {sidebarCollapsed && <div className="flex-1" />}

        {/* Persistent bottom Usage Micro-Card + Preferences */}
        <div className="shrink-0 border-t border-line-soft p-2">
          {!sidebarCollapsed && (
            <button
              type="button"
              data-slot="usage-micro-card"
              onClick={() => setActiveView('usage')}
              className="hx-focus hx-press mb-2 flex w-full cursor-pointer flex-col gap-1.5 rounded-[var(--r-card)] bg-inset px-2.5 py-2 text-left shadow-[inset_0_0_0_1px_var(--line-soft)] hover:bg-hover"
            >
              <div className="flex items-center justify-between text-[11.5px]">
                <span className="font-mono font-medium text-ink tabular-nums">{tokPerSec}</span>
                {quotaPct != null && (
                  <span className="font-mono text-ink-3 tabular-nums">
                    {isEstimated ? '~' : ''}
                    {Math.round(quotaPct)}%
                  </span>
                )}
              </div>
              {quotaPct != null && (
                <Progress
                  value={quotaPct}
                  tone={quotaTone}
                  aria-label={t('sidebar.usageCardQuota')}
                  className="h-[3px]"
                />
              )}
              <div className="truncate text-[11px] text-ink-3">
                {usageMicroCard?.primary_backend_name ?? t('sidebar.usageCardTitle')}
              </div>
            </button>
          )}

          {debugLoggingEnabled && (
            <div className={sidebarCollapsed ? 'mb-1.5 flex justify-center' : 'mb-2'}>
              <Tooltip>
                <TooltipTrigger asChild>
                  <button
                    type="button"
                    data-slot="debug-log-indicator"
                    aria-label={t('debugLogs.activeBadgeAria')}
                    onClick={() => setSettingsOpen(true)}
                    className={[
                      'hx-focus hx-press inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-full bg-orange-tint text-[11px] font-medium text-orange-ink [--hx-shadow:inset_0_0_0_1px_color-mix(in_oklch,var(--orange)_calc(30%*var(--tint-ring)),transparent)] hover:opacity-90',
                      sidebarCollapsed ? 'size-6 p-0' : 'h-6 w-full px-2.5',
                    ].join(' ')}
                  >
                    <Dot tone="warn" pulse />
                    <Icon name="logs" size={12} />
                    {!sidebarCollapsed && <span className="truncate">{t('debugLogs.activeBadge')}</span>}
                  </button>
                </TooltipTrigger>
                <TooltipContent side="right">{t('debugLogs.activeBadgeTooltip')}</TooltipContent>
              </Tooltip>
            </div>
          )}

          <div className={`flex items-center ${sidebarCollapsed ? 'flex-col gap-1.5' : 'gap-1'}`}>
            <IconButton
              label={t('sidebar.openBrowser')}
              action="toggleBrowserSidecar"
              size="sm"
              on={sidecarOpen}
              onClick={toggleBrowserSidecar}
            >
              <Icon name="panel-right" size={15} />
            </IconButton>

            <IconButton
              label={t('pty.openButton')}
              size="sm"
              on={ptyDrawerOpen}
              data-toggle-pty-btn
              onClick={togglePtyDrawer}
            >
              <Icon name="terminal" size={15} />
            </IconButton>

            <IconButton
              label={t('sidebar.commandPalette')}
              action="commandPalette"
              size="sm"
              onClick={() => setCommandPaletteOpen(true)}
            >
              <Icon name="search" size={15} />
            </IconButton>

            <IconButton
              label={`${t('theme.label')}: ${t(`theme.${themePref === 'night' ? 'dark' : themePref}`)}`}
              size="sm"
              onClick={cycleTheme}
            >
              <Icon name={themePref === 'light' ? 'sun' : themePref === 'dark' || themePref === 'night' ? 'moon' : 'computer'} size={15} />
            </IconButton>

            <IconButton
              label={t('settings.open')}
              action="openSettings"
              size="sm"
              on={settingsOpen}
              data-open-settings-btn
              onClick={() => setSettingsOpen(true)}
            >
              <Icon name="settings" size={15} />
            </IconButton>
          </div>
        </div>
      </aside>

      {/* Sidebar ResizeHandle */}
      <ResizeHandle
        label={t('layout.sidebarWidth')}
        value={effectiveSidebarW}
        limits={SIDEBAR_LIMITS}
        direction={1}
        collapsed={sidebarCollapsed}
        tipTitle={sidebarCollapsed ? t('layout.showSidebar') : t('layout.hideSidebar')}
        tipBinding={bindingFor('toggleSidebar')}
        tipExtra={t('layout.doubleClickReset')}
        snapLabel={t('layout.snapCollapse')}
        onDrag={(r) => {
          if (r.collapsed) setSidebarCollapsed(true)
          else {
            setSidebarCollapsed(false)
            setSidebarWidth(r.width)
          }
        }}
        onCommit={(r) => {
          if (r.collapsed) setSidebarCollapsed(true)
          else {
            setSidebarCollapsed(false)
            setSidebarWidth(r.width)
          }
        }}
        onClick={toggleSidebar}
        onDoubleClick={() => {
          setSidebarCollapsed(false)
          setSidebarWidth(SIDEBAR_DEFAULT_WIDTH)
        }}
        onToggle={toggleSidebar}
      />

      {/* Single shell-level assertive live region for CUA announcements regardless of sidecar state */}
      <div role="status" aria-live="assertive" className="sr-only" data-cua-live>
        {cuaAnnouncement}
      </div>

      {/* Center Workspace (>= 480px unless sidecar is full-width) */}
      {!(sidecarOpen && sidecarFullWidth) && (
        <main
          data-slot="main-workspace"
          className="relative flex h-full min-w-[480px] flex-1 flex-col overflow-hidden bg-[var(--app-main)]"
          style={{ ['--col-w' as string]: sidecarOpen ? '560px' : '720px' }}
        >
          {/* D21 Restart Recovery Banner — 100% hidden when 0 unresolved checkpoints exist */}
          {unresolvedCheckpoints.length > 0 && (
            <div
              role="region"
              aria-label={t('recovery.bannerTitle')}
              data-slot="recovery-banner"
              className="shrink-0 border-b border-line bg-orange-tint px-4 py-2.5 text-[12px] text-ink"
            >
              <div className="mx-auto flex w-full max-w-[960px] flex-col gap-2">
                <div className="flex flex-wrap items-center gap-2">
                  <Icon name="warn" size={14} className="shrink-0 text-orange" />
                  <span className="font-medium text-orange-ink">{t('recovery.bannerTitle')}</span>
                  <Badge variant="warn">
                    {t('recovery.bannerCount', { count: unresolvedCheckpoints.length })}
                  </Badge>
                </div>
                <div className="flex flex-col gap-1.5">
                  {unresolvedCheckpoints.map((entry) => {
                    const key = `${entry.command_id}:${entry.action_id}`
                    const busy = resolvingCheckpointKey === key
                    const reasonText =
                      entry.disposition.kind === 'pending_human_approval_review' ||
                      entry.has_pending_human_approval
                        ? t('recovery.bannerPendingApproval')
                        : entry.disposition.kind === 'halted_max_attempts'
                          ? t('recovery.bannerHalted')
                          : t('recovery.bannerUnknownWrite')
                    return (
                      <div
                        key={key}
                        data-recovery-checkpoint={entry.command_id}
                        className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-surface px-3 py-2 shadow-[var(--shadow-xs)]"
                      >
                        <div className="min-w-0 flex-1">
                          <div className="font-medium text-ink">{entry.summary}</div>
                          <div className="text-[11.5px] text-ink-2">{reasonText}</div>
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          <Button
                            size="xs"
                            variant="primary"
                            loading={busy}
                            disabled={resolvingCheckpointKey !== null}
                            data-recovery-confirm={entry.command_id}
                            onClick={() =>
                              void resolveRecoveryCheckpoint(entry.command_id, entry.action_id, 'confirm_resume')
                            }
                          >
                            {t('recovery.confirmResume')}
                          </Button>
                          <Button
                            size="xs"
                            variant="ghost"
                            className="text-red-ink"
                            loading={busy}
                            disabled={resolvingCheckpointKey !== null}
                            data-recovery-abandon={entry.command_id}
                            onClick={() =>
                              void resolveRecoveryCheckpoint(entry.command_id, entry.action_id, 'abandon')
                            }
                          >
                            {t('recovery.safelyAbandon')}
                          </Button>
                        </div>
                      </div>
                    )
                  })}
                </div>
              </div>
            </div>
          )}

          {/* Floating Non-Preemptive CUA Capsule (P1-4: hidden when sidecar is open so sidecar top bar exclusively hosts CUA chrome) */}
          {!sidecarOpen && (
            <div className="pointer-events-none absolute top-3 right-4 z-[19] max-w-[min(520px,calc(100%-32px))]">
              <CuaStatusCapsule />
            </div>
          )}
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">{children}</div>
          <PtyDrawer />
        </main>
      )}

      {/* Right On-Demand Browser & CUA Sidecar */}
      {sidecarOpen && (
        <>
          {!sidecarFullWidth && (
            <ResizeHandle
              label={t('layout.sidecarWidth')}
              value={sidecarWidth}
              limits={{ min: SIDECAR_MIN_WIDTH, max: sidecarMax, push: sidecarMax + 40 }}
              direction={-1}
              tipTitle={t('keys.toggleBrowserSidecar')}
              tipBinding={bindingFor('toggleBrowserSidecar')}
              fullLabel={t('layout.snapFullWidth')}
              onDrag={(r) => {
                if (!r.full) setSidecarWidth(r.width)
              }}
              onCommit={(r) => {
                if (r.full) toggleSidecarFullWidth()
                else setSidecarWidth(r.width)
              }}
              onDoubleClick={() => setSidecarWidth(SIDECAR_DEFAULT_WIDTH)}
              onToggle={toggleBrowserSidecar}
            />
          )}
          <div
            style={sidecarFullWidth ? undefined : { width: sidecarWidth }}
            className={sidecarFullWidth ? 'h-full min-w-0 flex-1' : 'h-full shrink-0'}
          >
            <BrowserCuaSidecar />
          </div>
        </>
      )}

      <CommandPalette />
      <GlobalSettingsDialog />
      <ScmHookApprovalDialog />
    </div>
  )
}
