// Wave 3 Thin Three-Pane AppShell Assembler (D28-D39 + D40 <= 320 lines).
// P0-1: Removed floating absolute-positioned workbench toggle; ChatHeader owns the 44px top bar in Chat view,
// and non-chat views render a clean non-floating 44px view bar so nothing ever collides with content or CUA pill.
// P1-5: NeedsYou nav item shows a 6px bg-orange micro-dot when unresolved items exist.
import { useMemo, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { BellDot, FolderGit2, Layers, PanelRightClose, PanelRightOpen, Stethoscope, UserPlus } from 'lucide-react'
import type { WorkspaceScope } from '@hexagon/protocol-ts'
import { useAppStore, type MainView } from '@/store'
import { isLiveRecoverySummary, localizeRecoverySummary } from '@/lib/formatProtocolError'
import { isHiringDraftUnfinished } from '@/lib/hiringHelpers'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { bindingFor, formatBinding } from '@/keymap'
import { isMacDesktopTauri } from '@/transport'
import { countUnifiedProjects } from '@/lib/projectsModel'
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
import { ResizeHandle } from '@/components/ui/resize-handle'
import { ShortcutKbd } from '@/components/ui/kbd'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { CuaStatusCapsule } from '@/components/views/CuaStatusCapsule'
import { ScmHookApprovalDialog } from '@/components/views/WorktreeGitHubPanel'
import { UnifiedThreadsView } from '@/components/views/UnifiedThreadsView'
import { DoctorModal } from '@/components/views/DoctorModal'
import { CommandPalette } from './CommandPalette'
import { ConnectionStatusBanner } from './ConnectionStatusBanner'
import { GlobalSearchModal } from './GlobalSearchModal'
import { GlobalSettingsDialog } from './GlobalSettingsDialog'
import { NativePromptBanner } from './NativePromptBanner'
import { PtyDrawer } from './PtyDrawer'
import { RightWorkbench } from './RightWorkbench'
import { UpdateCenterPopover } from './UpdateCenterPopover'
import { UpdateResumeBanner } from './UpdateResumeBanner'
import { EcosystemImportPanel } from '@/components/settings/EcosystemImportPanel'
import { SidebarProjectsSection } from './SidebarProjectsSection'
import { SidebarSessionsList } from './SidebarSessionsList'
import { SidebarFooterDock } from './SidebarFooterDock'

const PRIMARY_NAV: { id: MainView; icon: IconName; labelKey: string; action?: 'viewChat' | 'viewBots' | 'viewUsage' }[] = [
  { id: 'chat', icon: 'message', labelKey: 'sidebar.navChat', action: 'viewChat' },
  { id: 'needs-you', icon: 'inbox', labelKey: 'sidebar.navNeedsYou' },
  { id: 'projects', icon: 'folder', labelKey: 'sidebar.navProjects' },
  { id: 'bots', icon: 'bot', labelKey: 'sidebar.navBots', action: 'viewBots' },
  { id: 'hiring', icon: 'users', labelKey: 'sidebar.navHiring' },
  { id: 'usage', icon: 'chart-column', labelKey: 'sidebar.navUsage', action: 'viewUsage' },
]

export function AppShell({ children, macOverride }: { children: ReactNode; macOverride?: boolean }) {
  const { t } = useTranslation()
  const macDesktop = isMacDesktopTauri(macOverride)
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
  const setWorkbenchResizing = useAppStore((s) => s.setWorkbenchResizing)
  const focusMode = useAppStore((s) => s.focusMode)
  const cuaAnnouncement = useAppStore((s) => s.cuaAnnouncement)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const setUnifiedThreadsOpen = useAppStore((s) => s.setUnifiedThreadsOpen)
  const setDoctorModalOpen = useAppStore((s) => s.setDoctorModalOpen)
  const needsYouEntries = useAppStore((s) => s.needsYouEntries)
  const askWizardsById = useAppStore((s) => s.askWizardsById)
  const needsYouCount = useMemo(() => {
    const seenKeys = new Set<string>()
    let count = 0
    for (const w of Object.values(askWizardsById)) {
      const st = w.state ?? 'pending'
      if (st !== 'pending' && st !== 'drafted' && st !== 'expired_to_needs_you') continue
      const nyId = w.needs_you_item_id?.trim() || null
      const wizId = w.wizard_id.trim()
      if ((nyId && seenKeys.has(nyId)) || (wizId && seenKeys.has(wizId))) continue
      if (nyId) seenKeys.add(nyId)
      if (wizId) seenKeys.add(wizId)
      count += 1
    }
    for (const entry of needsYouEntries) {
      if (!seenKeys.has(entry.item_id.trim())) count += 1
    }
    return count
  }, [askWizardsById, needsYouEntries])
  const sessions = useAppStore((s) => s.sessions)
  const snapshots = useAppStore((s) => s.snapshots)
  const hiringSession = useAppStore((s) => s.hiringSession)
  const hasUnfinishedHiringDraft = isHiringDraftUnfinished(hiringSession?.state)
  const projects = useAppStore((s) => s.projects)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const projectsCount = useMemo(
    () => countUnifiedProjects(projects, boundWorkspaces),
    [projects, boundWorkspaces],
  )
  const recoveryQueue = useAppStore((s) => s.recoveryQueue)
  const resolvingCheckpointKey = useAppStore((s) => s.resolvingCheckpointKey)
  const resolveRecoveryCheckpoint = useAppStore((s) => s.resolveRecoveryCheckpoint)

  const unresolvedCheckpoints = (recoveryQueue?.entries ?? []).filter(
    (entry) => entry.status !== 'completed' && entry.status !== 'cancelled' && entry.disposition.kind !== 'terminal',
  )
  const resolveCheckpointWorkspaceName = (sessionId: string): string | null => {
    const resolveScope = (scopeId: string, fallbackWs?: WorkspaceScope | null): string | null => {
      const proj = projects.find((p) => p.workspace.kind !== 'unbound' && p.workspace.scope_id === scopeId)
      if (proj && proj.workspace.kind !== 'unbound') {
        return proj.display_name || readableWorkspaceName(proj.workspace, scopeId)
      }
      const bw = boundWorkspaces.find((w) => w.scope_id === scopeId)
      if (bw) return readableWorkspaceName(bw, scopeId)
      if (fallbackWs && fallbackWs.kind !== 'unbound') {
        return readableWorkspaceName(fallbackWs, scopeId)
      }
      return null
    }
    const snapWs = snapshots[sessionId]?.summary.workspace
    if (snapWs && snapWs.kind !== 'unbound') return resolveScope(snapWs.scope_id, snapWs)
    const sessWs = sessions.find((s) => s.session_id === sessionId)?.workspace
    if (sessWs && sessWs.kind !== 'unbound') return resolveScope(sessWs.scope_id, sessWs)
    const nyEntry = needsYouEntries.find(
      (ny) => ny.detail.kind === 'recovery_checkpoint' && ny.detail.entry.session_id === sessionId,
    )
    if (nyEntry?.workspace_scope_id) return resolveScope(nyEntry.workspace_scope_id)
    return null
  }
  const isCheckpointWorkspaceBound = (sessionId: string): boolean => {
    const snapWs = snapshots[sessionId]?.summary.workspace
    if (snapWs) return snapWs.kind !== 'unbound'
    const sessWs = sessions.find((s) => s.session_id === sessionId)?.workspace
    if (sessWs) return sessWs.kind !== 'unbound'
    const nyEntry = needsYouEntries.find(
      (ny) => ny.detail.kind === 'recovery_checkpoint' && ny.detail.entry.session_id === sessionId,
    )
    if (nyEntry) return nyEntry.workspace_scope_id != null
    return false
  }
  const effectiveSidebarW = sidebarCollapsed ? SIDEBAR_COLLAPSED_WIDTH : sidebarWidth
  const sidecarMax =
    typeof window !== 'undefined' ? Math.max(SIDECAR_MIN_WIDTH + 80, Math.round(window.innerWidth * 0.62)) : 780
  const activeNavMeta = PRIMARY_NAV.find((n) => n.id === activeView)

  return (
    <div
      data-slot="app-shell"
      data-focus-mode={focusMode ? '' : undefined}
      className="flex h-full w-full overflow-hidden bg-page text-ink"
    >
      <aside
        data-slot="sidebar"
        data-collapsed={sidebarCollapsed ? 'true' : 'false'}
        aria-label={t('app.name')}
        style={{ width: effectiveSidebarW }}
        className="flex h-full shrink-0 flex-col bg-sidebar select-none"
      >
        {!sidebarCollapsed ? (
          <div
            data-slot="sidebar-brand-row"
            data-tauri-drag-region=""
            data-mac-traffic-lights={macDesktop ? 'true' : undefined}
            className={
              macDesktop
                ? 'flex h-9 shrink-0 items-center gap-1 pr-2 pb-1 pl-[78px]'
                : 'flex h-10 shrink-0 items-center gap-1 px-3'
            }
          >
            <span
              data-tauri-drag-region=""
              className="min-w-0 flex-1 truncate text-[13px] font-semibold leading-none tracking-[-.01em] text-ink"
            >
              {t('app.name')}
            </span>
            <div className="flex shrink-0 items-center gap-0.5">
              <UpdateCenterPopover compact />
              <IconButton label={t('sidebar.collapse')} action="toggleSidebar" size="sm" onClick={toggleSidebar}>
                <Icon name="panel-left-open" size={14} />
              </IconButton>
            </div>
          </div>
        ) : macDesktop ? (
          <>
            {/* Native macOS Overlay titlebar traffic-light safe area (36px drag strip; controls move into <main> header) */}
            <div
              data-tauri-drag-region=""
              data-slot="macos-titlebar-safe-area"
              aria-hidden="true"
              className="h-9 w-full shrink-0"
            />
            {sidecarOpen && sidecarFullWidth && (
              <div
                data-slot="sidebar-brand-row"
                data-collapsed-titlebar-controls="true"
                className="flex shrink-0 flex-col items-center gap-1 px-1 pb-1"
              >
                <IconButton label={t('sidebar.expand')} action="toggleSidebar" size="sm" onClick={toggleSidebar}>
                  <Icon name="panel-left" size={14} />
                </IconButton>
                <UpdateCenterPopover compact />
              </div>
            )}
          </>
        ) : (
          <div
            data-slot="sidebar-brand-row"
            className="flex h-10 shrink-0 items-center justify-center gap-0.5 px-1"
          >
            <UpdateCenterPopover compact />
            <IconButton label={t('sidebar.expand')} action="toggleSidebar" size="sm" onClick={toggleSidebar}>
              <Icon name="panel-left" size={14} />
            </IconButton>
          </div>
        )}

        <div className="px-2 pt-1 pb-2">
          {sidebarCollapsed ? (
            <IconButton label={t('sidebar.newChat')} action="newChat" onClick={() => void createNewSession()} className="mx-auto flex">
              <Icon name="plus" size={16} />
            </IconButton>
          ) : (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button size="sm" variant="ink" className="w-full justify-between" data-new-chat-btn onClick={() => void createNewSession()}>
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

        <nav aria-label={t('palette.groupNavigation')} className="flex flex-col gap-0.5 px-2">
          {PRIMARY_NAV.map((item) => {
            const active = activeView === item.id
            const count = item.id === 'needs-you' ? needsYouCount : item.id === 'projects' ? projectsCount : 0
            const showNeedsYouDot = item.id === 'needs-you' && needsYouCount > 0
            const showHiringDot = item.id === 'hiring' && hasUnfinishedHiringDraft
            if (sidebarCollapsed) {
              return (
                <div key={item.id} className="relative mx-auto">
                  <IconButton label={t(item.labelKey)} action={item.action} on={active} data-nav-view={item.id} onClick={() => setActiveView(item.id)} className="flex">
                    {item.id === 'needs-you' ? <BellDot className="size-4" /> : item.id === 'projects' ? <FolderGit2 className="size-4" /> : item.id === 'hiring' ? <UserPlus className="size-4" /> : <Icon name={item.icon} size={16} />}
                  </IconButton>
                  {showNeedsYouDot && (
                    <span
                      data-needs-you-nav-dot
                      aria-hidden="true"
                      className="pointer-events-none absolute top-1 right-1 size-1.5 rounded-full bg-orange"
                    />
                  )}
                  {showHiringDot && (
                    <span
                      data-hiring-nav-dot
                      aria-hidden="true"
                      className="pointer-events-none absolute top-1 right-1 size-1.5 rounded-full bg-accent-strong"
                    />
                  )}
                </div>
              )
            }
            return (
              <button
                key={item.id}
                type="button"
                data-nav-view={item.id}
                aria-current={active ? 'page' : undefined}
                onClick={() => setActiveView(item.id)}
                title={item.action ? `${t(item.labelKey)} · ${formatBinding(bindingFor(item.action))}` : t(item.labelKey)}
                className={[
                  'hx-focus hx-press flex h-8 w-full cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 text-[13px] transition-colors',
                  active ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                ].join(' ')}
              >
                {item.id === 'needs-you' ? <BellDot className="size-[15px] shrink-0" /> : item.id === 'projects' ? <FolderGit2 className="size-[15px] shrink-0" /> : item.id === 'hiring' ? <UserPlus className="size-[15px] shrink-0" /> : <Icon name={item.icon} size={15} />}
                <span className="min-w-0 flex-1 truncate text-left">{t(item.labelKey)}</span>
                {showNeedsYouDot && (
                  <span
                    data-needs-you-nav-dot
                    aria-hidden="true"
                    className="size-1.5 shrink-0 rounded-full bg-orange"
                  />
                )}
                {showHiringDot && (
                  <span
                    data-hiring-nav-dot
                    aria-hidden="true"
                    className="size-1.5 shrink-0 rounded-full bg-accent-strong"
                  />
                )}
                {count > 0 && (
                  <span className="inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-inset px-1 font-mono text-[10px] font-medium tabular-nums text-ink-2 ring-1 ring-line">
                    {count}
                  </span>
                )}
                {item.action && <ShortcutKbd binding={bindingFor(item.action)} />}
              </button>
            )
          })}
        </nav>

        <div className="mt-1 flex flex-col gap-0.5 px-2">
          {sidebarCollapsed ? (
            <>
              <IconButton
                label={t('p2b.unifiedThreadsTitle')}
                action="unifiedThreads"
                data-open-unified-threads-btn
                onClick={() => setUnifiedThreadsOpen(true)}
                className="mx-auto flex"
              >
                <Layers className="size-4" />
              </IconButton>
              <IconButton
                label={t('p2b.doctorTitle')}
                data-open-doctor-btn
                onClick={() => setDoctorModalOpen(true)}
                className="mx-auto flex"
              >
                <Stethoscope className="size-4" />
              </IconButton>
            </>
          ) : (
            <>
              <button
                type="button"
                data-open-unified-threads-btn
                onClick={() => setUnifiedThreadsOpen(true)}
                title={`${t('p2b.unifiedThreadsTitle')} · ${formatBinding(bindingFor('unifiedThreads'))}`}
                className="hx-focus hx-press flex h-8 w-full cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 text-[13px] text-ink-2 transition-colors hover:bg-hover hover:text-ink"
              >
                <Layers className="size-[15px] shrink-0" />
                <span className="min-w-0 flex-1 truncate text-left">{t('p2b.unifiedThreadsTitle')}</span>
                <ShortcutKbd binding={bindingFor('unifiedThreads')} />
              </button>
              <button
                type="button"
                data-open-doctor-btn
                onClick={() => setDoctorModalOpen(true)}
                title={t('p2b.doctorTitle')}
                className="hx-focus hx-press flex h-8 w-full cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 text-[13px] text-ink-2 transition-colors hover:bg-hover hover:text-ink"
              >
                <Stethoscope className="size-[15px] shrink-0" />
                <span className="min-w-0 flex-1 truncate text-left">{t('p2b.doctorTitle')}</span>
              </button>
            </>
          )}
        </div>

        {!sidebarCollapsed ? (
          <>
            <SidebarProjectsSection />
            <SidebarSessionsList />
          </>
        ) : (
          <div className="flex-1" />
        )}
        <SidebarFooterDock collapsed={sidebarCollapsed} />
      </aside>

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

      <div role="status" aria-live="assertive" className="sr-only" data-cua-live>
        {cuaAnnouncement}
      </div>

      {!(sidecarOpen && sidecarFullWidth) && (
        <main
          data-slot="main-workspace"
          className="relative flex h-full min-w-[320px] flex-1 flex-col overflow-hidden bg-[var(--app-main)]"
          style={{ ['--col-w' as string]: sidecarOpen ? '560px' : '720px' }}
        >
          {/* Non-floating 44px bar for non-chat views (Chat view owns its unified 44px ChatHeader) */}
          {activeView !== 'chat' && (
            <div
              data-slot="view-header-bar"
              data-tauri-drag-region=""
              className={[
                '@container flex h-11 min-w-0 shrink-0 items-center justify-between gap-2 overflow-hidden border-b border-line bg-page',
                sidebarCollapsed && macDesktop ? 'pr-4 pl-0' : 'px-4',
              ].join(' ')}
            >
              <div
                data-slot="view-header-leading"
                data-tauri-drag-region=""
                className="flex h-full min-w-0 flex-1 items-center gap-2 overflow-hidden"
              >
                {sidebarCollapsed && macDesktop && (
                  <div
                    data-slot="sidebar-brand-row"
                    data-collapsed-titlebar-controls="true"
                    className="flex h-full shrink-0 items-center gap-0.5 border-r border-line-soft pr-2 pl-[24px]"
                  >
                    <IconButton label={t('sidebar.expand')} action="toggleSidebar" size="sm" onClick={toggleSidebar}>
                      <Icon name="panel-left" size={14} />
                    </IconButton>
                    <UpdateCenterPopover compact />
                  </div>
                )}
                <span data-tauri-drag-region="" className="min-w-0 truncate text-[13px] font-medium text-ink-2">
                  {activeNavMeta ? t(activeNavMeta.labelKey) : t('app.name')}
                </span>
              </div>
              <div data-slot="view-header-actions" className="ml-2 flex shrink-0 items-center gap-1.5">
                <button
                  type="button"
                  data-workbench-toggle-btn
                  aria-label={t('workbench.toggleRight')}
                  title={`${t('workbench.toggleRight')} · ${formatBinding(bindingFor('toggleBrowserSidecar'))}`}
                  onClick={toggleBrowserSidecar}
                  className={[
                    'hx-focus inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[7px] transition-colors',
                    sidecarOpen
                      ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
                      : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  {sidecarOpen ? <PanelRightClose className="size-3.5" /> : <PanelRightOpen className="size-3.5" />}
                </button>
              </div>
            </div>
          )}

          <UpdateResumeBanner />
          <ConnectionStatusBanner />
          <NativePromptBanner />

          {unresolvedCheckpoints.length > 0 && activeView !== 'needs-you' && (() => {
            const allLiveCheckpoints = unresolvedCheckpoints.every((entry) =>
              isLiveRecoverySummary(entry.summary),
            )
            const recoveryBannerTitle = allLiveCheckpoints
              ? t('recovery.bannerTitleLive')
              : t('recovery.bannerTitle')
            return (
            <div
              role="region"
              aria-label={recoveryBannerTitle}
              data-slot="recovery-banner"
              data-recovery-mode={allLiveCheckpoints ? 'live' : 'restart'}
              className="shrink-0 border-b border-line border-l-2 border-l-[var(--orange)] bg-inset px-4 py-2.5 text-[12px] text-ink"
            >
              <div className="mx-auto flex w-full max-w-[960px] flex-col gap-2">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="size-1.5 shrink-0 rounded-full bg-orange" aria-hidden="true" />
                  <span className="font-medium text-ink">{recoveryBannerTitle}</span>
                  <span className="inline-flex items-center rounded-full bg-surface px-2 py-0.5 font-mono text-[11px] font-medium text-ink-2 ring-1 ring-line">
                    {t('recovery.bannerCount', { count: unresolvedCheckpoints.length })}
                  </span>
                </div>
                <div className="flex flex-col gap-1.5">
                  {unresolvedCheckpoints.map((entry) => {
                    const key = `${entry.command_id}:${entry.action_id}`
                    const busy = resolvingCheckpointKey === key
                    const isLiveEntry = isLiveRecoverySummary(entry.summary)
                    const workspaceBound = isCheckpointWorkspaceBound(entry.session_id)
                    const localizedSummary = localizeRecoverySummary(entry.summary, t, {
                      workspaceBound,
                    })
                    const workspaceLabel = resolveCheckpointWorkspaceName(entry.session_id)
                    const reasonText =
                      entry.disposition.kind === 'pending_human_approval_review' || entry.has_pending_human_approval
                        ? isLiveEntry
                          ? t('recovery.bannerPendingApprovalLive')
                          : t('recovery.bannerPendingApproval')
                        : entry.disposition.kind === 'halted_max_attempts'
                          ? t('recovery.bannerHalted')
                          : !workspaceBound
                            ? isLiveEntry
                              ? t('recovery.bannerUnknownProcessUnbound')
                              : t('recovery.bannerUnknownProcessRestartUnbound')
                            : isLiveEntry
                              ? t('recovery.bannerUnknownWriteLive')
                              : t('recovery.bannerUnknownWrite')
                    return (
                      <div key={key} data-recovery-checkpoint={entry.command_id} className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-surface px-3 py-2 shadow-[var(--shadow-card)]">
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="font-medium text-ink">{localizedSummary}</span>
                            {workspaceLabel && (
                              <span
                                data-recovery-workspace={entry.command_id}
                                className="inline-flex max-w-[200px] items-center gap-1 rounded-full bg-inset px-2 py-0.5 text-[11px] text-ink-2 ring-1 ring-line-soft"
                              >
                                <Icon name="folder" size={11} className="shrink-0 text-ink-3" />
                                <span className="truncate">{workspaceLabel}</span>
                              </span>
                            )}
                          </div>
                          <div className="text-[11.5px] text-ink-2">{reasonText}</div>
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          <Button size="xs" variant="primary" loading={busy} disabled={resolvingCheckpointKey !== null} data-recovery-confirm={entry.command_id} onClick={() => void resolveRecoveryCheckpoint(entry.command_id, entry.action_id, 'confirm_resume')}>
                            {t('recovery.confirmResume')}
                          </Button>
                          <Button size="xs" variant="ghost" className="text-red-ink" loading={busy} disabled={resolvingCheckpointKey !== null} data-recovery-abandon={entry.command_id} onClick={() => void resolveRecoveryCheckpoint(entry.command_id, entry.action_id, 'abandon')}>
                            {t('recovery.safelyAbandon')}
                          </Button>
                        </div>
                      </div>
                    )
                  })}
                </div>
              </div>
            </div>
            )
          })()}

          {!sidecarOpen && (
            <div className="pointer-events-none absolute top-12 right-4 z-[19] max-w-[min(520px,calc(100%-32px))]">
              <CuaStatusCapsule />
            </div>
          )}

          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">{children}</div>
          <PtyDrawer />
        </main>
      )}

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
              onDragStateChange={setWorkbenchResizing}
              onCommit={(r) => {
                setWorkbenchResizing(false)
                if (r.full) toggleSidecarFullWidth()
                else setSidecarWidth(r.width)
              }}
              onDoubleClick={() => setSidecarWidth(SIDECAR_DEFAULT_WIDTH)}
              onToggle={toggleBrowserSidecar}
            />
          )}
          <div
            data-slot="right-workbench-pane"
            style={sidecarFullWidth ? undefined : { flexBasis: sidecarWidth, width: sidecarWidth }}
            className={
              sidecarFullWidth
                ? 'flex h-full min-w-0 flex-1 flex-col overflow-hidden'
                : 'h-full min-w-[200px] max-w-full shrink overflow-hidden'
            }
          >
            {sidecarFullWidth && <NativePromptBanner />}
            <div className={sidecarFullWidth ? 'min-h-0 flex-1 overflow-hidden' : 'h-full w-full'}>
              <RightWorkbench clearMacTrafficLights={sidebarCollapsed && macDesktop && sidecarFullWidth} />
            </div>
          </div>
        </>
      )}

      <CommandPalette />
      <GlobalSearchModal />
      <GlobalSettingsDialog />
      <EcosystemImportPanel />
      <ScmHookApprovalDialog />
      <UnifiedThreadsView />
      <DoctorModal />
    </div>
  )
}
