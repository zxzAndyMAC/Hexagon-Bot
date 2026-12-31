// ADE-CORE-P2 Wave P2-B: Zero-Body Cross-Workspace Unified Threads View.
// Displays multi-facet filters (Running / NeedsYou / VerifyAlert / Failed / Workspace / Engine),
// cursor pagination, and full keyboard navigation (ArrowUp / ArrowDown / Enter / Escape).
// Strictly never hydrates message bodies (`INV-P2-11`).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle, BellDot, GitBranch, Layers, RefreshCw, X } from 'lucide-react'
import type { ThreadStatusFacet } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { EMPTY_UNIFIED_THREADS, unifiedThreadsFilterKey } from '@/stores/workspaceWorkbenchSlice'
import { bindingFor, isComposingEvent } from '@/keymap'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { isBackendReady, isDemoBackend, isDemoBackendId } from '@/components/ui/routeCascaderHelpers'
import { isBackendDispatchReady } from '@/components/engines/enginesHelpers'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { ShortcutKbd } from '@/components/ui/kbd'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

function isLegacyOfflineDemoName(title: string | null | undefined): boolean {
  return Boolean(title && /^offline\s+demo$/i.test(title.trim()))
}

const STATUS_FACETS: Array<{ value: ThreadStatusFacet | 'all'; labelKey: string }> = [
  { value: 'all', labelKey: 'p2b.facetAll' },
  { value: 'running', labelKey: 'p2b.facetRunning' },
  { value: 'needs_you', labelKey: 'p2b.facetNeedsYou' },
  { value: 'verify_alert', labelKey: 'p2b.facetVerifyAlert' },
  { value: 'failed', labelKey: 'p2b.facetFailed' },
  { value: 'idle', labelKey: 'p2b.facetIdle' },
]

function facetVariant(facet: ThreadStatusFacet): 'info' | 'warn' | 'err' | 'neutral' {
  switch (facet) {
    case 'running':
      return 'info'
    case 'needs_you':
    case 'verify_alert':
      return 'warn'
    case 'failed':
      return 'err'
    default:
      return 'neutral'
  }
}

export function UnifiedThreadsView() {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.unifiedThreadsOpen)
  const setOpen = useAppStore((s) => s.setUnifiedThreadsOpen)
  const rows = useAppStore((s) => s.unifiedThreads ?? EMPTY_UNIFIED_THREADS)
  const hasMore = useAppStore((s) => s.unifiedThreadsHasMore)
  const filter = useAppStore((s) => s.unifiedThreadsFilter)
  const loadedFilterKey = useAppStore((s) => s.unifiedThreadsLoadedFilterKey)
  const loading = useAppStore((s) => Boolean(s.workbenchP2BusyByKey['unified_threads:list']))
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const backends = useAppStore((s) => s.backends)
  const setUnifiedThreadsFilter = useAppStore((s) => s.setUnifiedThreadsFilter)
  const refreshUnifiedThreads = useAppStore((s) => s.refreshUnifiedThreads)
  const selectSession = useAppStore((s) => s.selectSession)
  const setActiveView = useAppStore((s) => s.setActiveView)

  const [selectedIndex, setSelectedIndex] = useState(0)
  const [workspaceSelectOpen, setWorkspaceSelectOpen] = useState(false)
  const [engineSelectOpen, setEngineSelectOpen] = useState(false)
  const dialogRef = useRef<HTMLDivElement | null>(null)
  const listBoxRef = useRef<HTMLDivElement | null>(null)
  const rowRefs = useRef<Map<string, HTMLButtonElement>>(new Map())
  const pendingFocusResultsRef = useRef(false)
  const focusGuardTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const openRef = useRef(open)
  const selectOpenRef = useRef(workspaceSelectOpen || engineSelectOpen)
  const currentFilterKey = unifiedThreadsFilterKey(filter)
  const [prevFilterKey, setPrevFilterKey] = useState(currentFilterKey)
  const [prevOpen, setPrevOpen] = useState(open)

  useEffect(() => {
    openRef.current = open
    selectOpenRef.current = workspaceSelectOpen || engineSelectOpen
  }, [open, workspaceSelectOpen, engineSelectOpen])

  const clearFocusGuardTimer = useCallback(() => {
    if (focusGuardTimerRef.current !== null) {
      clearTimeout(focusGuardTimerRef.current)
      focusGuardTimerRef.current = null
    }
  }, [])

  useEffect(() => clearFocusGuardTimer, [clearFocusGuardTimer])

  if (prevFilterKey !== currentFilterKey) {
    setPrevFilterKey(currentFilterKey)
    setSelectedIndex(0)
  }
  if (prevOpen !== open) {
    setPrevOpen(open)
    if (!open) {
      setWorkspaceSelectOpen(false)
      setEngineSelectOpen(false)
    } else {
      setSelectedIndex(0)
    }
  }

  const hasReadyRealEngine = useMemo(
    () =>
      backends.some(
        (b) =>
          !isDemoBackend(b) &&
          (isBackendDispatchReady(b) || isBackendReady(b) || b.ui_status.primary === 'ready'),
      ),
    [backends],
  )

  const backendNameById = useMemo(
    () => new Map(backends.map((b) => [b.backend_id, b.display_name])),
    [backends],
  )
  const resolveBackendLabel = useCallback(
    (backendId: string | null | undefined): string | null => {
      if (!backendId) return null
      const known = backendNameById.get(backendId)?.trim()
      if (known) return known
      if (UUID_RE.test(backendId.trim())) return t('p2b.unknownEngine')
      return backendId
    },
    [backendNameById, t],
  )

  useEffect(() => {
    if (!open) {
      pendingFocusResultsRef.current = false
      clearFocusGuardTimer()
      return
    }
    pendingFocusResultsRef.current = true
    void refreshUnifiedThreads({ append: false })
  }, [
    open,
    filter.statusFacet,
    filter.workspaceScopeId,
    filter.backendId,
    refreshUnifiedThreads,
    clearFocusGuardTimer,
  ])

  const clampedIdx = rows.length > 0 ? Math.min(selectedIndex, rows.length - 1) : 0
  const selectedSessionId = rows[clampedIdx]?.session_id ?? null

  const focusResultsTarget = useCallback(
    (explicitSessionId?: string | null) => {
      const box = listBoxRef.current
      if (!box) return
      const targetId = explicitSessionId ?? selectedSessionId
      const targetRow =
        (targetId ? rowRefs.current.get(targetId) : undefined) ??
        box.querySelector<HTMLButtonElement>('[data-unified-thread-row]')
      if (!loading && loadedFilterKey === currentFilterKey && targetRow) {
        targetRow.focus({ preventScroll: true })
        pendingFocusResultsRef.current = false
        return
      }
      box.focus({ preventScroll: true })
    },
    [loading, loadedFilterKey, currentFilterKey, selectedSessionId],
  )

  useEffect(() => {
    if (!open || !pendingFocusResultsRef.current) return
    if (loading || loadedFilterKey !== currentFilterKey) return
    if (workspaceSelectOpen || engineSelectOpen) return
    focusResultsTarget()
  }, [
    open,
    loading,
    loadedFilterKey,
    currentFilterKey,
    rows.length,
    selectedSessionId,
    workspaceSelectOpen,
    engineSelectOpen,
    focusResultsTarget,
  ])

  const scheduleFocusRecoveryGuard = useCallback(() => {
    clearFocusGuardTimer()
    focusGuardTimerRef.current = setTimeout(() => {
      focusGuardTimerRef.current = null
      if (!openRef.current || selectOpenRef.current) return
      const activeEl = document.activeElement
      const dialogEl = dialogRef.current
      if (!dialogEl) return
      if (!dialogEl.contains(activeEl) || activeEl === dialogEl) {
        focusResultsTarget()
      }
    }, 0)
  }, [clearFocusGuardTimer, focusResultsTarget])

  const openThread = async (sessionId: string) => {
    setOpen(false)
    setActiveView('chat')
    await selectSession(sessionId)
  }

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogContent
        ref={dialogRef}
        data-slot="unified-threads-view"
        className="flex h-[min(640px,84vh)] w-[min(760px,calc(100vw-32px))] flex-col overflow-hidden p-0"
        onOpenAutoFocus={(e) => {
          e.preventDefault()
          pendingFocusResultsRef.current = true
          focusResultsTarget()
          scheduleFocusRecoveryGuard()
        }}
        onKeyDown={(e) => {
          if (e.defaultPrevented || isComposingEvent(e)) return
          if (workspaceSelectOpen || engineSelectOpen) return
          const target = e.target as HTMLElement | null
          const isThreadListTarget = Boolean(
            target?.closest('[data-unified-thread-row], [data-unified-threads-listbox]'),
          )
          if (
            target &&
            !isThreadListTarget &&
            Boolean(
              target.closest(
                '[data-slot="select-content"], [data-slot="select-trigger"], [role="combobox"], [role="listbox"], button',
              ),
            )
          ) {
            return
          }
          if (e.key === 'ArrowDown') {
            e.preventDefault()
            const nextIdx = rows.length > 0 ? Math.min(rows.length - 1, clampedIdx + 1) : 0
            setSelectedIndex(nextIdx)
            const nextRow = rows[nextIdx]
            if (nextRow) {
              rowRefs.current.get(nextRow.session_id)?.focus({ preventScroll: true })
            }
          } else if (e.key === 'ArrowUp') {
            e.preventDefault()
            const nextIdx = Math.max(0, clampedIdx - 1)
            setSelectedIndex(nextIdx)
            const nextRow = rows[nextIdx]
            if (nextRow) {
              rowRefs.current.get(nextRow.session_id)?.focus({ preventScroll: true })
            }
          } else if (e.key === 'Enter') {
            e.preventDefault()
            e.stopPropagation()
            if (loading || loadedFilterKey !== currentFilterKey) return
            const focusedRowId =
              target
                ?.closest<HTMLElement>('[data-unified-thread-row]')
                ?.getAttribute('data-unified-thread-row') ?? null
            const targetSessionId = focusedRowId ?? rows[clampedIdx]?.session_id ?? null
            if (targetSessionId) {
              void openThread(targetSessionId)
            }
          } else if (e.key === 'Escape') {
            e.preventDefault()
            setOpen(false)
          }
        }}
      >
        <div className="shrink-0 border-b border-line-soft px-5 py-3.5">
          <DialogHeader>
            <DialogIcon tone="mute">
              <Layers className="size-4" />
            </DialogIcon>
            <div className="min-w-0 flex-1">
              <DialogTitle className="flex items-center gap-2">
                <span>{t('p2b.unifiedThreadsTitle')}</span>
                <ShortcutKbd binding={bindingFor('unifiedThreads')} />
              </DialogTitle>
              <DialogDescription>{t('p2b.unifiedThreadsSubtitle')}</DialogDescription>
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <Button
                size="xs"
                variant="ghost"
                loading={loading}
                data-threads-refresh-btn
                onClick={() => {
                  pendingFocusResultsRef.current = true
                  void refreshUnifiedThreads({ append: false }).then(() => {
                    if (openRef.current && !selectOpenRef.current) {
                      focusResultsTarget()
                    }
                  })
                }}
              >
                <RefreshCw className="size-3" />
              </Button>
              <IconButton label={t('common.close')} size="sm" onClick={() => setOpen(false)}>
                <X className="size-3.5" />
              </IconButton>
            </div>
          </DialogHeader>
        </div>

        <div className="flex shrink-0 flex-col gap-2 border-b border-line-soft bg-inset px-5 py-2.5">
          <div className="flex flex-wrap items-center gap-1" role="tablist" aria-label={t('p2b.facetFilterLabel')}>
            {STATUS_FACETS.map((item) => {
              const active =
                (item.value === 'all' && filter.statusFacet === null) ||
                filter.statusFacet === item.value
              return (
                <Button
                  key={item.value}
                  size="xs"
                  variant={active ? 'primary' : 'default'}
                  data-threads-facet={item.value}
                  onClick={() => {
                    const nextFacet = item.value === 'all' ? null : item.value
                    pendingFocusResultsRef.current = true
                    setSelectedIndex(0)
                    if (nextFacet === filter.statusFacet) {
                      focusResultsTarget(rows[0]?.session_id ?? null)
                    } else {
                      setUnifiedThreadsFilter({ statusFacet: nextFacet })
                    }
                  }}
                >
                  {t(item.labelKey)}
                </Button>
              )
            })}
          </div>

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <Select
              open={workspaceSelectOpen}
              onOpenChange={setWorkspaceSelectOpen}
              value={filter.workspaceScopeId ?? '__all__'}
              onValueChange={(v) => {
                pendingFocusResultsRef.current = true
                setSelectedIndex(0)
                setUnifiedThreadsFilter({ workspaceScopeId: v === '__all__' ? null : v })
              }}
            >
              <SelectTrigger aria-label={t('p2b.filterWorkspace')} data-threads-workspace-filter>
                <SelectValue placeholder={t('p2b.allWorkspaces')} />
              </SelectTrigger>
              <SelectContent
                onCloseAutoFocus={(e) => {
                  if (!pendingFocusResultsRef.current) return
                  e.preventDefault()
                  focusResultsTarget()
                }}
              >
                <SelectItem value="__all__">{t('p2b.allWorkspaces')}</SelectItem>
                {boundWorkspaces.map((ws) => (
                  <SelectItem key={ws.scope_id} value={ws.scope_id}>
                    {readableWorkspaceName(ws, ws.scope_id)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>

            <Select
              open={engineSelectOpen}
              onOpenChange={setEngineSelectOpen}
              value={filter.backendId ?? '__all__'}
              onValueChange={(v) => {
                pendingFocusResultsRef.current = true
                setSelectedIndex(0)
                setUnifiedThreadsFilter({ backendId: v === '__all__' ? null : v })
              }}
            >
              <SelectTrigger aria-label={t('p2b.filterEngine')} data-threads-engine-filter>
                <SelectValue placeholder={t('p2b.allEngines')} />
              </SelectTrigger>
              <SelectContent
                onCloseAutoFocus={(e) => {
                  if (!pendingFocusResultsRef.current) return
                  e.preventDefault()
                  focusResultsTarget()
                }}
              >
                <SelectItem value="__all__">{t('p2b.allEngines')}</SelectItem>
                {backends.map((b) => (
                  <SelectItem key={b.backend_id} value={b.backend_id}>
                    {b.display_name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        </div>

        <div
          ref={listBoxRef}
          tabIndex={-1}
          data-unified-threads-listbox
          className="min-h-0 flex-1 overflow-y-auto px-5 py-3 outline-none"
          role="listbox"
          aria-activedescendant={selectedSessionId ? `unified-thread-opt-${selectedSessionId}` : undefined}
          aria-label={t('p2b.unifiedThreadsTitle')}
        >
          {rows.length === 0 ? (
            <div className="rounded-[var(--r-card)] bg-inset px-4 py-8 text-center text-[12.5px] text-ink-3">
              {loading ? t('p2b.unifiedThreadsLoading') : t('p2b.unifiedThreadsEmpty')}
            </div>
          ) : (
            <div className="flex flex-col gap-1.5">
              {rows.map((row, idx) => {
                const selected = idx === clampedIdx
                const backendLabel = resolveBackendLabel(row.backend_id)
                const rawTitle = row.title?.trim() ?? ''
                const rowHasRealBackend = Boolean(row.backend_id && !isDemoBackendId(row.backend_id))
                const displayTitle =
                  !rawTitle ||
                  ((hasReadyRealEngine || rowHasRealBackend) && isLegacyOfflineDemoName(rawTitle))
                    ? t('sidebar.newChat')
                    : rawTitle
                return (
                  <button
                    key={row.session_id}
                    ref={(el) => {
                      if (el) rowRefs.current.set(row.session_id, el)
                      else rowRefs.current.delete(row.session_id)
                    }}
                    id={`unified-thread-opt-${row.session_id}`}
                    type="button"
                    role="option"
                    tabIndex={selected ? 0 : -1}
                    aria-selected={selected}
                    data-unified-thread-row={row.session_id}
                    data-thread-backend-id={row.backend_id ?? undefined}
                    data-selected={selected ? 'true' : 'false'}
                    onFocus={() => setSelectedIndex(idx)}
                    onMouseEnter={(e) => {
                      if (workspaceSelectOpen || engineSelectOpen) return
                      setSelectedIndex(idx)
                      e.currentTarget.focus({ preventScroll: true })
                    }}
                    onClick={() => void openThread(row.session_id)}
                    className={[
                      'hx-focus flex w-full cursor-pointer items-center justify-between gap-3 rounded-[var(--r-sm)] px-3 py-2 text-left transition-colors',
                      selected ? 'bg-hover-2 text-ink' : 'bg-surface hover:bg-hover',
                    ].join(' ')}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="truncate text-[13px] font-medium text-ink">
                          {displayTitle}
                        </span>
                        <Badge variant={facetVariant(row.status_facet)}>
                          {t(`p2b.facet.${row.status_facet}`)}
                        </Badge>
                        {row.has_needs_you && <BellDot className="size-3.5 shrink-0 text-orange-ink" />}
                        {row.has_verify_alert && (
                          <AlertTriangle className="size-3.5 shrink-0 text-orange-ink" />
                        )}
                      </div>
                      <div className="mt-0.5 flex flex-wrap items-center gap-2 text-[11.5px] text-ink-3">
                        {row.workspace_label && <span>{row.workspace_label}</span>}
                        {row.worktree_branch && (
                          <span className="inline-flex items-center gap-1 font-mono">
                            <GitBranch className="size-3" />
                            {row.worktree_branch}
                          </span>
                        )}
                        {backendLabel && (
                          <span
                            data-thread-backend-label
                            data-thread-backend-id={row.backend_id ?? undefined}
                          >
                            {backendLabel}
                          </span>
                        )}
                        <span className="font-mono tabular-nums">
                          {t('p2b.epochBadge', { epoch: row.active_epoch_no ?? 1 })}
                        </span>
                      </div>
                    </div>
                  </button>
                )
              })}
            </div>
          )}

          {hasMore && (
            <div className="mt-3 flex justify-center">
              <Button
                size="xs"
                variant="default"
                loading={loading}
                data-threads-load-more
                onClick={() => void refreshUnifiedThreads({ append: true })}
              >
                {t('p2b.loadMoreThreads')}
              </Button>
            </div>
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}
