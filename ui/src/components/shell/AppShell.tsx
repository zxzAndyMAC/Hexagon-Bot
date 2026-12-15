// Wave 3 Thin Three-Pane AppShell Assembler (D28-D39 + D40 <= 320 lines).
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { BellDot, Check, Columns2, Columns3, FolderGit2, Grid2x2, Square } from 'lucide-react'
import { useAppStore, type MainView, type SplitLayoutMode } from '@/store'
import { bindingFor, formatBinding } from '@/keymap'
import {
  SIDEBAR_COLLAPSED_WIDTH,
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_LIMITS,
  SIDECAR_DEFAULT_WIDTH,
  SIDECAR_MIN_WIDTH,
} from '@/layout'
import { Icon, type IconName } from '@/components/Icon'
import { HexagonLogo } from '@/components/ui/HexagonLogo'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { ResizeHandle } from '@/components/ui/resize-handle'
import { ShortcutKbd } from '@/components/ui/kbd'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { CuaStatusCapsule } from '@/components/views/CuaStatusCapsule'
import { ScmHookApprovalDialog } from '@/components/views/WorktreeGitHubPanel'
import { CommandPalette } from './CommandPalette'
import { GlobalSettingsDialog } from './GlobalSettingsDialog'
import { PtyDrawer } from './PtyDrawer'
import { RightWorkbench } from './RightWorkbench'
import { UpdateCenterPopover } from './UpdateCenterPopover'
import { SidebarSessionsList } from './SidebarSessionsList'
import { SidebarFooterDock } from './SidebarFooterDock'
import { computeDownwardPopoverStyle } from './popoverPosition'

const PRIMARY_NAV: { id: MainView; icon: IconName; labelKey: string; action?: 'viewChat' | 'viewBots' | 'viewUsage' }[] = [
  { id: 'chat', icon: 'message', labelKey: 'sidebar.navChat', action: 'viewChat' },
  { id: 'needs-you', icon: 'inbox', labelKey: 'sidebar.navNeedsYou' },
  { id: 'projects', icon: 'folder', labelKey: 'sidebar.navProjects' },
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
  const cuaAnnouncement = useAppStore((s) => s.cuaAnnouncement)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const needsYouCount = useAppStore((s) => s.needsYouEntries.length)
  const projectsCount = useAppStore((s) => s.projects.length)
  const splitLayout = useAppStore((s) => s.splitLayout)
  const setSplitLayout = useAppStore((s) => s.setSplitLayout)
  const recoveryQueue = useAppStore((s) => s.recoveryQueue)
  const resolvingCheckpointKey = useAppStore((s) => s.resolvingCheckpointKey)
  const resolveRecoveryCheckpoint = useAppStore((s) => s.resolveRecoveryCheckpoint)

  const [splitMenuOpen, setSplitMenuOpen] = useState(false)
  const [splitPos, setSplitPos] = useState<CSSProperties | null>(null)
  const splitAnchorRef = useRef<HTMLButtonElement | null>(null)
  const splitPopRef = useRef<HTMLDivElement | null>(null)

  useLayoutEffect(() => {
    if (!splitMenuOpen) return
    const update = () => setSplitPos(computeDownwardPopoverStyle(splitAnchorRef.current, 176, true))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [splitMenuOpen])

  useEffect(() => {
    if (!splitMenuOpen) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setSplitMenuOpen(false)
    }
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node
      if (splitAnchorRef.current?.contains(target) || splitPopRef.current?.contains(target)) return
      setSplitMenuOpen(false)
    }
    window.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [splitMenuOpen])

  const unresolvedCheckpoints = (recoveryQueue?.entries ?? []).filter(
    (entry) => entry.status !== 'completed' && entry.status !== 'cancelled' && entry.disposition.kind !== 'terminal',
  )
  const effectiveSidebarW = sidebarCollapsed ? SIDEBAR_COLLAPSED_WIDTH : sidebarWidth
  const sidecarMax =
    typeof window !== 'undefined' ? Math.max(SIDECAR_MIN_WIDTH + 80, Math.round(window.innerWidth * 0.62)) : 780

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
        {/* Native macOS Overlay titlebar traffic-light safe area (36px drag strip) */}
        <div data-tauri-drag-region="" data-slot="macos-titlebar-safe-area" aria-hidden="true" className="h-9 w-full shrink-0" />

        <div
          data-slot="sidebar-brand-row"
          className={sidebarCollapsed ? 'flex shrink-0 flex-col items-center gap-1.5 px-2 pb-1.5' : 'flex h-10 shrink-0 items-center gap-1.5 px-2.5'}
        >
          <span className="grid size-7 shrink-0 place-items-center rounded-[var(--r-sm)] bg-ink text-page" aria-hidden>
            <HexagonLogo size={15} />
          </span>
          {!sidebarCollapsed && (
            <span className="min-w-0 flex-1 truncate text-[13.5px] font-semibold tracking-[-.01em]">
              {t('app.name')}
            </span>
          )}
          <UpdateCenterPopover />
          <IconButton label={sidebarCollapsed ? t('sidebar.expand') : t('sidebar.collapse')} action="toggleSidebar" size="sm" onClick={toggleSidebar}>
            <Icon name={sidebarCollapsed ? 'panel-left' : 'panel-left-open'} size={15} />
          </IconButton>
        </div>

        <div className="px-2 pb-2">
          {sidebarCollapsed ? (
            <IconButton label={t('sidebar.newChat')} action="newChat" onClick={() => void createNewSession()} className="mx-auto flex">
              <Icon name="plus" size={16} />
            </IconButton>
          ) : (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button size="sm" className="w-full justify-between" data-new-chat-btn onClick={() => void createNewSession()}>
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
            if (sidebarCollapsed) {
              return (
                <IconButton key={item.id} label={t(item.labelKey)} action={item.action} on={active} data-nav-view={item.id} onClick={() => setActiveView(item.id)} className="mx-auto flex">
                  {item.id === 'needs-you' ? <BellDot className="size-4" /> : item.id === 'projects' ? <FolderGit2 className="size-4" /> : <Icon name={item.icon} size={16} />}
                </IconButton>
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
                {item.id === 'needs-you' ? <BellDot className="size-[15px] shrink-0" /> : item.id === 'projects' ? <FolderGit2 className="size-[15px] shrink-0" /> : <Icon name={item.icon} size={15} />}
                <span className="min-w-0 flex-1 truncate text-left">{t(item.labelKey)}</span>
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

        {!sidebarCollapsed ? <SidebarSessionsList /> : <div className="flex-1" />}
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
          className="relative flex h-full min-w-[480px] flex-1 flex-col overflow-hidden bg-[var(--app-main)]"
          style={{ ['--col-w' as string]: sidecarOpen ? '560px' : '720px' }}
        >
          {/* Far-Right Icon-Only Split Layout + Right Workbench Toggle (D30-2 & D30-3) */}
          <div data-slot="workspace-top-right-controls" className="pointer-events-auto absolute top-2 right-3 z-[18] flex items-center gap-1">
            <button
              ref={splitAnchorRef}
              type="button"
              data-split-layout-btn
              aria-label={t('workbench.splitLayout')}
              title={t('workbench.splitLayout')}
              onClick={() => setSplitMenuOpen((v) => !v)}
              className={[
                'hx-focus inline-flex size-7 cursor-pointer items-center justify-center rounded-[var(--r-sm)] text-ink-2 transition-colors',
                splitLayout !== '1x1' || splitMenuOpen ? 'bg-hover-2 text-ink' : 'hover:bg-hover hover:text-ink',
              ].join(' ')}
            >
              {splitLayout === '1x1' ? <Square className="size-3.5" /> : splitLayout === '1x2' ? <Columns2 className="size-3.5" /> : splitLayout === '1x3' ? <Columns3 className="size-3.5" /> : <Grid2x2 className="size-3.5" />}
            </button>
            <IconButton label={t('workbench.toggleRight')} action="toggleBrowserSidecar" size="sm" on={sidecarOpen} data-workbench-toggle-btn onClick={toggleBrowserSidecar}>
              <Icon name={sidecarOpen ? 'panel-right-open' : 'panel-right'} size={15} />
            </IconButton>
          </div>

          {unresolvedCheckpoints.length > 0 && (
            <div role="region" aria-label={t('recovery.bannerTitle')} data-slot="recovery-banner" className="shrink-0 border-b border-line bg-orange-tint px-4 py-2.5 text-[12px] text-ink">
              <div className="mx-auto flex w-full max-w-[960px] flex-col gap-2">
                <div className="flex flex-wrap items-center gap-2">
                  <Icon name="warn" size={14} className="shrink-0 text-orange" />
                  <span className="font-medium text-orange-ink">{t('recovery.bannerTitle')}</span>
                  <Badge variant="warn">{t('recovery.bannerCount', { count: unresolvedCheckpoints.length })}</Badge>
                </div>
                <div className="flex flex-col gap-1.5">
                  {unresolvedCheckpoints.map((entry) => {
                    const key = `${entry.command_id}:${entry.action_id}`
                    const busy = resolvingCheckpointKey === key
                    const reasonText =
                      entry.disposition.kind === 'pending_human_approval_review' || entry.has_pending_human_approval
                        ? t('recovery.bannerPendingApproval')
                        : entry.disposition.kind === 'halted_max_attempts'
                          ? t('recovery.bannerHalted')
                          : t('recovery.bannerUnknownWrite')
                    return (
                      <div key={key} data-recovery-checkpoint={entry.command_id} className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-surface px-3 py-2 shadow-[var(--shadow-xs)]">
                        <div className="min-w-0 flex-1">
                          <div className="font-medium text-ink">{entry.summary}</div>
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
          )}

          {!sidecarOpen && (
            <div className="pointer-events-none absolute top-11 right-4 z-[19] max-w-[min(520px,calc(100%-32px))]">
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
              onCommit={(r) => {
                if (r.full) toggleSidecarFullWidth()
                else setSidecarWidth(r.width)
              }}
              onDoubleClick={() => setSidecarWidth(SIDECAR_DEFAULT_WIDTH)}
              onToggle={toggleBrowserSidecar}
            />
          )}
          <div style={sidecarFullWidth ? undefined : { width: sidecarWidth }} className={sidecarFullWidth ? 'h-full min-w-0 flex-1' : 'h-full shrink-0'}>
            <RightWorkbench />
          </div>
        </>
      )}

      {splitMenuOpen &&
        splitPos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div ref={splitPopRef} style={splitPos} role="menu" data-slot="split-layout-menu" className="hx-reveal z-[75] rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line">
            {(
              [
                { id: '1x1', label: '1×1', icon: Square },
                { id: '1x2', label: '1×2', icon: Columns2 },
                { id: '1x3', label: '1×3', icon: Columns3 },
                { id: '2x2', label: '2×2', icon: Grid2x2 },
              ] as { id: SplitLayoutMode; label: string; icon: typeof Square }[]
            ).map((item) => {
              const LayoutIcon = item.icon
              return (
                <button
                  key={item.id}
                  type="button"
                  role="menuitemradio"
                  aria-checked={splitLayout === item.id}
                  data-split-option={item.id}
                  onClick={() => {
                    setSplitLayout(item.id)
                    setSplitMenuOpen(false)
                  }}
                  className={['flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[12px]', splitLayout === item.id ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink'].join(' ')}
                >
                  <span className="flex items-center gap-2">
                    <LayoutIcon className="size-3.5" />
                    <span className="font-mono">{item.label}</span>
                  </span>
                  {splitLayout === item.id && <Check className="size-3.5 text-accent-ink" />}
                </button>
              )
            })}
          </div>,
          document.body,
        )}

      <CommandPalette />
      <GlobalSettingsDialog />
      <ScmHookApprovalDialog />
    </div>
  )
}
