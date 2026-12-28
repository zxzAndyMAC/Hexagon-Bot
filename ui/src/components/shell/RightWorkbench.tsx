// D29-9 + P1-3 + D58 UX §1.5 Dynamic Multi-Tab Right Workbench (`h-11` 44px header aligned with ChatHeader & sidebar).
// - `+` add-tab sits immediately right of the tab rail (4px gap) and stays pinned on horizontal overflow.
// - Overflow reveals edge fade masks, wheel-to-horizontal scroll, and a compact ChevronDown "All tabs" portal menu.
// - Rightmost fixed action cluster has ONLY 2 clean toggles: split/full-width (`mod+\`) and collapse right panel (`alt+mod+B`).
// - Lazy-loads IdeEditorPane via React.lazy to preserve the ~35MB idle footprint.
import { Suspense, lazy, useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type WheelEvent } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import {
  ChevronDown,
  Code2,
  Columns2,
  FileCode2,
  GitBranch,
  GitCompare,
  Globe,
  Maximize2,
  PanelRightClose,
  Plus,
  Terminal,
  X,
} from 'lucide-react'
import { useAppStore, type WorkbenchTabKind } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { computeDownwardPopoverStyle } from '@/components/shell/popoverPosition'
import { ArtifactPreviewPane } from '@/components/artifacts/ArtifactPreviewPane'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { DiffWorkbenchPane } from '@/components/views/DiffWorkbenchPane'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Spinner } from '@/components/ui/spinner'

const LazyIdeEditorPane = lazy(() => import('@/components/views/IdeEditorPane'))

const TAB_META: Record<Exclude<WorkbenchTabKind, 'launcher'>, { icon: typeof Globe; labelKey: string; descKey: string }> = {
  ide: { icon: Code2, labelKey: 'workbench.tabIde', descKey: 'workbench.descIde' },
  diff: { icon: GitCompare, labelKey: 'workbench.tabDiff', descKey: 'workbench.descDiff' },
  browser: { icon: Globe, labelKey: 'workbench.tabBrowser', descKey: 'workbench.descBrowser' },
  worktree: { icon: GitBranch, labelKey: 'workbench.tabWorktree', descKey: 'workbench.descWorktree' },
  terminal: { icon: Terminal, labelKey: 'workbench.tabTerminal', descKey: 'workbench.descTerminal' },
  artifact: { icon: FileCode2, labelKey: 'workbench.tabArtifact', descKey: 'workbench.descArtifact' },
}

export function RightWorkbench({ clearMacTrafficLights = false }: { clearMacTrafficLights?: boolean } = {}) {
  const { t } = useTranslation()
  const workbenchTabs = useAppStore((s) => s.workbenchTabs)
  const activeWorkbenchTabId = useAppStore((s) => s.activeWorkbenchTabId)
  const openWorkbenchTab = useAppStore((s) => s.openWorkbenchTab)
  const activateWorkbenchTab = useAppStore((s) => s.activateWorkbenchTab)
  const closeWorkbenchTab = useAppStore((s) => s.closeWorkbenchTab)
  const addLauncherWorkbenchTab = useAppStore((s) => s.addLauncherWorkbenchTab)
  const sidecarOpen = useAppStore((s) => s.sidecarOpen)
  const sidecarFullWidth = useAppStore((s) => s.sidecarFullWidth)
  const toggleSidecarFullWidth = useAppStore((s) => s.toggleSidecarFullWidth)
  const toggleBrowserSidecar = useAppStore((s) => s.toggleBrowserSidecar)
  const setPtyDrawerOpen = useAppStore((s) => s.setPtyDrawerOpen)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const sessions = useAppStore((s) => s.sessions)
  const snapshots = useAppStore((s) => s.snapshots)

  const tabsRef = useRef<HTMLDivElement | null>(null)
  const allTabsTriggerRef = useRef<HTMLButtonElement | null>(null)
  const allTabsMenuRef = useRef<HTMLDivElement | null>(null)

  const [isOverflowing, setIsOverflowing] = useState(false)
  const [canScrollLeft, setCanScrollLeft] = useState(false)
  const [canScrollRight, setCanScrollRight] = useState(false)
  const [allTabsOpen, setAllTabsOpen] = useState(false)
  const [allTabsPos, setAllTabsPos] = useState<CSSProperties | null>(null)

  const activeTab = workbenchTabs.find((tb) => tb.id === activeWorkbenchTabId) ?? workbenchTabs[0] ?? null
  const hasBrowserTab = workbenchTabs.some((tb) => tb.kind === 'browser')
  const isBrowserActive = activeTab?.kind === 'browser'
  const workspace = activeSessionId
    ? (snapshots[activeSessionId]?.summary.workspace ??
        sessions.find((s) => s.session_id === activeSessionId)?.workspace ??
        ({ kind: 'unbound' as const }))
    : ({ kind: 'unbound' as const })

  const updateOverflow = useCallback(() => {
    const el = tabsRef.current
    if (!el) return
    const overflow = el.scrollWidth > el.clientWidth + 1
    setIsOverflowing(overflow)
    setCanScrollLeft(overflow && el.scrollLeft > 1)
    setCanScrollRight(overflow && el.scrollLeft + el.clientWidth < el.scrollWidth - 1)
    if (!overflow) setAllTabsOpen(false)
  }, [])

  useLayoutEffect(() => {
    updateOverflow()
    const el = tabsRef.current
    if (!el) return
    let ro: ResizeObserver | null = null
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(updateOverflow)
      ro.observe(el)
    }
    window.addEventListener('resize', updateOverflow)
    return () => {
      ro?.disconnect()
      window.removeEventListener('resize', updateOverflow)
    }
  }, [updateOverflow, workbenchTabs.length])

  useEffect(() => {
    if (!activeTab || !tabsRef.current) return
    const activeEl = tabsRef.current.querySelector<HTMLElement>(`[data-workbench-tab-id="${activeTab.id}"]`)
    if (activeEl && typeof activeEl.scrollIntoView === 'function') {
      activeEl.scrollIntoView({ inline: 'nearest', block: 'nearest' })
    }
    updateOverflow()
  }, [activeTab, updateOverflow])

  useLayoutEffect(() => {
    if (!allTabsOpen) return
    const update = () => setAllTabsPos(computeDownwardPopoverStyle(allTabsTriggerRef.current, 224, true))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [allTabsOpen])

  useEffect(() => {
    if (!allTabsOpen) return
    const onDown = (e: MouseEvent) => {
      const node = e.target as Node
      if (allTabsTriggerRef.current?.contains(node) || allTabsMenuRef.current?.contains(node)) return
      setAllTabsOpen(false)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        setAllTabsOpen(false)
        allTabsTriggerRef.current?.focus()
      }
    }
    document.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey, true)
    return () => {
      document.removeEventListener('mousedown', onDown)
      window.removeEventListener('keydown', onKey, true)
    }
  }, [allTabsOpen])

  const handleTabsWheel = (e: WheelEvent<HTMLDivElement>) => {
    const el = tabsRef.current
    if (!el || !isOverflowing) return
    if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
      el.scrollLeft += e.deltaY
      updateOverflow()
    }
  }

  const handleLaunch = (kind: Exclude<WorkbenchTabKind, 'launcher'>) => {
    if (kind === 'terminal') {
      setPtyDrawerOpen(true)
    }
    openWorkbenchTab(kind)
  }

  return (
    <div data-slot="right-workbench" className="flex h-full min-h-0 min-w-0 w-full flex-col overflow-hidden bg-surface text-ink">
      {/* Dynamic Closable Tab Bar (44px / h-11 aligned with ChatHeader & macOS safe-zone baseline) */}
      <div
        data-slot="right-workbench-header"
        data-tauri-drag-region=""
        className={[
          'flex h-11 min-w-0 shrink-0 items-center gap-1 overflow-hidden border-b border-line bg-page',
          clearMacTrafficLights ? 'pr-2 pl-[24px]' : 'px-2',
        ].join(' ')}
      >
        <div
          data-slot="right-workbench-rail"
          data-tauri-drag-region=""
          className="flex h-full min-w-0 flex-1 items-center gap-1 overflow-hidden"
        >
          <div className="relative flex min-w-0 max-w-full items-center overflow-hidden">
            {canScrollLeft && (
              <div
                aria-hidden="true"
                data-workbench-fade="left"
                className="pointer-events-none absolute inset-y-0 left-0 z-10 w-5 bg-gradient-to-r from-page to-transparent"
              />
            )}
            <div
              ref={tabsRef}
              role="tablist"
              data-slot="right-workbench-tabs"
              onScroll={updateOverflow}
              onWheel={handleTabsWheel}
              className="flex min-w-0 flex-nowrap items-center gap-1 overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
            >
              {workbenchTabs.map((tab) => {
                const isActive = activeTab?.id === tab.id
                const meta = tab.kind !== 'launcher' ? TAB_META[tab.kind] : null
                const TabIcon = meta?.icon ?? Plus
                const tabTitle = tab.title ?? (meta ? t(meta.labelKey) : t('workbench.newTab'))
                return (
                  <div
                    key={tab.id}
                    role="tab"
                    aria-selected={isActive}
                    data-workbench-tab={tab.kind}
                    data-workbench-tab-id={tab.id}
                    onAuxClick={(e) => {
                      if (e.button === 1) {
                        e.preventDefault()
                        closeWorkbenchTab(tab.id)
                      }
                    }}
                    className={[
                      'group/tab inline-flex h-[30px] min-w-[104px] max-w-[180px] shrink-0 items-center gap-1.5 rounded-[7px] px-2 text-[11.5px] transition-colors',
                      isActive
                        ? 'bg-surface font-medium text-ink shadow-[var(--shadow-xs)]'
                        : 'text-ink-2 hover:bg-hover hover:text-ink',
                    ].join(' ')}
                  >
                    <button
                      type="button"
                      title={tabTitle}
                      onClick={() => activateWorkbenchTab(tab.id)}
                      className="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left"
                    >
                      <TabIcon className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
                      <span className="min-w-0 truncate">{tabTitle}</span>
                    </button>
                    <button
                      type="button"
                      aria-label={t('common.close')}
                      data-workbench-tab-close={tab.id}
                      onClick={() => closeWorkbenchTab(tab.id)}
                      className={[
                        'shrink-0 cursor-pointer rounded p-0.5 text-ink-3 transition-opacity hover:bg-hover-2 hover:text-ink',
                        isActive ? 'opacity-75 hover:opacity-100' : 'opacity-0 group-hover/tab:opacity-75 focus-visible:opacity-100 hover:opacity-100',
                      ].join(' ')}
                    >
                      <X className="size-3" />
                    </button>
                  </div>
                )
              })}
            </div>
            {canScrollRight && (
              <div
                aria-hidden="true"
                data-workbench-fade="right"
                className="pointer-events-none absolute inset-y-0 right-0 z-10 w-5 bg-gradient-to-l from-page to-transparent"
              />
            )}
          </div>

          <IconButton
            data-workbench-add-tab
            label={t('workbench.newTab')}
            onClick={addLauncherWorkbenchTab}
            className="rounded-[7px] text-ink-3"
          >
            <Plus className="size-3.5" />
          </IconButton>

          {isOverflowing && (
            <button
              ref={allTabsTriggerRef}
              type="button"
              data-workbench-all-tabs-btn
              aria-haspopup="menu"
              aria-expanded={allTabsOpen}
              aria-label={t('workbench.allTabs')}
              title={t('workbench.allTabs')}
              onClick={() => setAllTabsOpen((v) => !v)}
              className="hx-focus inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[7px] text-ink-3 transition-colors hover:bg-hover hover:text-ink"
            >
              <ChevronDown className="size-3.5" />
            </button>
          )}

          <div className="h-full min-w-0 flex-1" data-tauri-drag-region="" />
        </div>

        <div
          data-slot="right-workbench-actions"
          className="flex shrink-0 items-center gap-0.5 border-l border-line-soft bg-page pl-1.5"
        >
          <IconButton
            data-workbench-fullwidth-btn
            label={sidecarFullWidth ? t('workbench.restoreSplit') : t('workbench.expandFullWidth')}
            action="toggleSidecarFullWidth"
            onClick={toggleSidecarFullWidth}
            className="rounded-[7px]"
          >
            {sidecarFullWidth ? <Columns2 className="size-3.5" /> : <Maximize2 className="size-3.5" />}
          </IconButton>

          <IconButton
            data-workbench-collapse-btn
            label={t('workbench.collapseRight')}
            action="toggleBrowserSidecar"
            onClick={toggleBrowserSidecar}
            className="rounded-[7px]"
          >
            <PanelRightClose className="size-[15px]" />
          </IconButton>
        </div>
      </div>

      {allTabsOpen &&
        allTabsPos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={allTabsMenuRef}
            style={allTabsPos}
            role="menu"
            data-slot="workbench-all-tabs-menu"
            aria-label={t('workbench.allTabs')}
            className="hx-reveal z-[80] max-h-[280px] overflow-y-auto rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            {workbenchTabs.map((tab) => {
              const isActive = activeTab?.id === tab.id
              const meta = tab.kind !== 'launcher' ? TAB_META[tab.kind] : null
              const TabIcon = meta?.icon ?? Plus
              const tabTitle = tab.title ?? (meta ? t(meta.labelKey) : t('workbench.newTab'))
              return (
                <div
                  key={tab.id}
                  data-all-tabs-item={tab.id}
                  className={[
                    'flex items-center justify-between gap-1 rounded-[7px] px-2 py-1.5 text-[12px] transition-colors',
                    isActive ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      activateWorkbenchTab(tab.id)
                      setAllTabsOpen(false)
                    }}
                    className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left"
                  >
                    <TabIcon className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
                    <span className="truncate">{tabTitle}</span>
                  </button>
                  <button
                    type="button"
                    aria-label={t('common.close')}
                    data-all-tabs-close={tab.id}
                    onClick={() => closeWorkbenchTab(tab.id)}
                    className="shrink-0 cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover-2 hover:text-ink"
                  >
                    <X className="size-3" />
                  </button>
                </div>
              )
            })}
          </div>,
          document.body,
        )}

      {/* Active Workbench Body */}
      <div className="min-h-0 flex-1 overflow-hidden">
        {hasBrowserTab && (
          <div
            data-slot="workbench-browser-keepalive"
            aria-hidden={!isBrowserActive || undefined}
            className={isBrowserActive ? 'h-full min-h-0 w-full overflow-hidden' : 'hidden'}
          >
            <BrowserCuaSidecar isVisible={isBrowserActive && sidecarOpen} />
          </div>
        )}
        {isBrowserActive ? null : !activeTab || activeTab.kind === 'launcher' ? (
          <div
            data-slot="workbench-launcher"
            className="flex h-full flex-col items-center justify-center overflow-y-auto p-6"
          >
            <div className="w-full max-w-[440px]">
              <div className="mb-4 text-center">
                <h2 className="text-[14.5px] font-semibold tracking-[-0.015em] text-ink">
                  {t('workbench.launcherTitle')}
                </h2>
                <p className="mt-1 text-[12px] text-ink-3">{t('workbench.launcherSubtitle')}</p>
              </div>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                {(Object.keys(TAB_META) as Exclude<WorkbenchTabKind, 'launcher'>[]).map((kind) => {
                  const meta = TAB_META[kind]
                  const LauncherIcon = meta.icon
                  return (
                    <button
                      key={kind}
                      type="button"
                      data-workbench-launch={kind}
                      onClick={() => handleLaunch(kind)}
                      className="hx-focus flex cursor-pointer items-start gap-2.5 rounded-[var(--r-card)] bg-surface p-3 text-left shadow-[var(--shadow-card)] transition-colors hover:bg-hover"
                    >
                      <span className="grid size-7 shrink-0 place-items-center rounded-[var(--r-sm)] bg-inset text-ink-2 shadow-[var(--shadow-xs)]">
                        <LauncherIcon className="size-3.5" />
                      </span>
                      <div className="min-w-0">
                        <div className="text-[12.5px] font-medium text-ink">{t(meta.labelKey)}</div>
                        <div className="mt-0.5 text-[11px] leading-snug text-ink-3">{t(meta.descKey)}</div>
                      </div>
                    </button>
                  )
                })}
              </div>
            </div>
          </div>
        ) : activeTab.kind === 'ide' ? (
          <Suspense
            fallback={
              <div className="flex h-full items-center justify-center gap-2 text-[12px] text-ink-3">
                <Spinner size={16} />
                {t('ide.loading')}
              </div>
            }
          >
            <LazyIdeEditorPane />
          </Suspense>
        ) : activeTab.kind === 'diff' ? (
          <DiffWorkbenchPane />
        ) : activeTab.kind === 'artifact' ? (
          <ArtifactPreviewPane />
        ) : activeTab.kind === 'worktree' ? (
          <div className="h-full overflow-auto p-4">
            {workspace.kind === 'git_repo' ? (
              <WorktreeGitHubPanel workspace={workspace} />
            ) : (
              <p className="py-8 text-center text-[12.5px] text-ink-3">{t('workbench.gitRequiresRepo')}</p>
            )}
          </div>
        ) : (
          <div
            data-slot="workbench-terminal-empty"
            className="flex h-full flex-col items-center justify-center gap-3 p-6 text-center text-[12px] text-ink-3"
          >
            <span className="grid size-9 place-items-center rounded-[var(--r-sm)] bg-inset text-ink-2 shadow-[var(--shadow-xs)] ring-1 ring-line-soft">
              <Terminal className="size-4" aria-hidden="true" />
            </span>
            <div className="flex max-w-[320px] flex-col gap-1">
              <span className="text-[12.5px] font-medium text-ink">{t('workbench.terminalDockHint')}</span>
              <span data-workbench-terminal-workspace className="text-[11.5px] text-ink-2">
                {workspace.kind !== 'unbound'
                  ? t('workbench.terminalActiveWorkspace', {
                      name: readableWorkspaceName(workspace, t('chat.workspaceBoundLabel')),
                    })
                  : t('workbench.terminalUnboundHint')}
              </span>
            </div>
            <Button
              size="sm"
              variant="primary"
              data-workbench-open-terminal
              onClick={() => setPtyDrawerOpen(true)}
            >
              <Terminal className="size-3.5" aria-hidden="true" />
              <span>{t('workbench.openTerminalBtn')}</span>
            </Button>
          </div>
        )}
      </div>
    </div>
  )
}
