// D29-9 + P1-3 Dynamic Multi-Tab Right Workbench (`h-11` 44px header aligned with ChatHeader & sidebar).
// - When 0 tabs are open or active tab is 'launcher', shows a centered launcher of openable views
//   (IDE Editor / Code Diff / Built-in Browser / Git & Worktree / Terminal PTY) with `--shadow-card`.
// - Each tab is closable with `×`; `+` adds a new launcher tab; far-right `×` closes workbench.
// - Lazy-loads IdeEditorPane via React.lazy to preserve the ~35MB idle footprint.
import { Suspense, lazy } from 'react'
import { useTranslation } from 'react-i18next'
import { Code2, FileCode2, GitBranch, GitCompare, Globe, Plus, Terminal, X } from 'lucide-react'
import { useAppStore, type WorkbenchTabKind } from '@/store'
import { ArtifactPreviewPane } from '@/components/artifacts/ArtifactPreviewPane'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { DiffWorkbenchPane } from '@/components/views/DiffWorkbenchPane'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'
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
  const setSidecarOpen = useAppStore((s) => s.setSidecarOpen)
  const setPtyDrawerOpen = useAppStore((s) => s.setPtyDrawerOpen)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const snapshots = useAppStore((s) => s.snapshots)

  const activeTab = workbenchTabs.find((tb) => tb.id === activeWorkbenchTabId) ?? workbenchTabs[0] ?? null
  const workspace = activeSessionId
    ? snapshots[activeSessionId]?.summary.workspace ?? { kind: 'unbound' as const }
    : { kind: 'unbound' as const }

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
          data-slot="right-workbench-tabs"
          data-tauri-drag-region=""
          className="flex min-w-0 flex-1 flex-nowrap items-center gap-1 overflow-x-auto"
        >
          {workbenchTabs.map((tab) => {
            const isActive = activeTab?.id === tab.id
            const meta = tab.kind !== 'launcher' ? TAB_META[tab.kind] : null
            const TabIcon = meta?.icon ?? Plus
            return (
              <div
                key={tab.id}
                role="tab"
                aria-selected={isActive}
                data-workbench-tab={tab.kind}
                className={[
                  'inline-flex h-[30px] max-w-[180px] shrink-0 items-center gap-1.5 rounded-[7px] px-2 text-[11.5px] transition-colors',
                  isActive
                    ? 'bg-surface font-medium text-ink shadow-[var(--shadow-xs)]'
                    : 'text-ink-2 hover:bg-hover hover:text-ink',
                ].join(' ')}
              >
                <button
                  type="button"
                  onClick={() => activateWorkbenchTab(tab.id)}
                  className="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left"
                >
                  <TabIcon className="size-3.5 shrink-0 text-ink-3" />
                  <span className="truncate">{tab.title ?? (meta ? t(meta.labelKey) : t('workbench.newTab'))}</span>
                </button>
                <button
                  type="button"
                  aria-label={t('common.close')}
                  onClick={() => closeWorkbenchTab(tab.id)}
                  className="cursor-pointer rounded p-0.5 text-ink-3 opacity-70 hover:bg-hover-2 hover:text-ink hover:opacity-100"
                >
                  <X className="size-3" />
                </button>
              </div>
            )
          })}
        </div>

        <div
          data-slot="right-workbench-actions"
          className="flex shrink-0 items-center gap-0.5 border-l border-line-soft bg-page pl-1.5"
        >
          <button
            type="button"
            data-workbench-add-tab
            aria-label={t('workbench.newTab')}
            title={t('workbench.newTab')}
            onClick={addLauncherWorkbenchTab}
            className="hx-focus inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[7px] text-ink-3 transition-colors hover:bg-hover hover:text-ink"
          >
            <Plus className="size-3.5" />
          </button>

          <button
            type="button"
            data-workbench-close-btn
            aria-label={t('workbench.toggleRight')}
            title={t('workbench.toggleRight')}
            onClick={() => setSidecarOpen(false)}
            className="hx-focus inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[7px] text-ink-3 transition-colors hover:bg-hover hover:text-ink"
          >
            <X className="size-3.5" />
          </button>
        </div>
      </div>

      {/* Active Workbench Body */}
      <div className="min-h-0 flex-1 overflow-hidden">
        {!activeTab || activeTab.kind === 'launcher' ? (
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
        ) : activeTab.kind === 'browser' ? (
          <BrowserCuaSidecar />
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
          <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center text-[12px] text-ink-3">
            <span>{t('workbench.terminalDockHint')}</span>
          </div>
        )}
      </div>
    </div>
  )
}
