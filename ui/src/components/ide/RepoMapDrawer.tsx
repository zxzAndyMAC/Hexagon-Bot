// ADE-CORE-P2 Wave P2-A: Compact <= 1K Token Dual-Segment RepoMap Drawer.
// Visualizes static L1 (<= 600t) and dynamic L3 (<= 400t) budgets (total <= 1,024t)
// and lets the user jump directly to ranked symbol definitions.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowUpRight, Layers, RefreshCw, X } from 'lucide-react'
import type { SessionId, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { computeRepoMapTokenStats } from '@/stores/codeIntelPulseSlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Dot } from '@/components/ui/dot'

export interface RepoMapDrawerProps {
  workspaceScopeId: WorkspaceScopeId | null
  sessionId?: SessionId | null
  mentionedPaths?: string[]
  /** Preferred explicit layout mode: `'bottom'` dock on narrow (<720px) panes, `'inline'` right pane on wide (>=720px). */
  layout?: 'inline' | 'bottom' | 'overlay'
  /** Legacy prop preserved for backward compatibility (`overlayMode={true}` -> `'overlay'`, `false` -> `'inline'`). */
  overlayMode?: boolean
  onOpenPath: (relPath: string, line?: number) => void
}

interface ParsedSymbolRow {
  relPath: string
  line: number
  signature: string
  segment: 'static_l1' | 'dynamic_l3'
}

function isRepoMapFenceLine(trimmed: string): boolean {
  return (
    !trimmed ||
    trimmed.startsWith('##') ||
    trimmed.startsWith('<<<') ||
    trimmed.startsWith('>>>') ||
    trimmed.startsWith('```') ||
    /^[-=]{3,}$/.test(trimmed)
  )
}

function parseRepoMapLines(
  content: string | undefined,
  segment: 'static_l1' | 'dynamic_l3',
): ParsedSymbolRow[] {
  if (!content) return []
  const rows: ParsedSymbolRow[] = []
  for (const rawLine of content.split(/\r?\n/)) {
    const trimmed = rawLine.trim()
    if (isRepoMapFenceLine(trimmed)) continue
    const matchWithLine = /^([^:\s][^:]*):(\d+):\s*(.*)$/.exec(trimmed)
    if (matchWithLine) {
      rows.push({
        relPath: matchWithLine[1],
        line: Math.max(1, Number(matchWithLine[2]) || 1),
        signature: matchWithLine[3] || matchWithLine[1],
        segment,
      })
      continue
    }
    const matchNoLine = /^([^:\s][^:]*):\s+(.+)$/.exec(trimmed)
    if (matchNoLine) {
      rows.push({
        relPath: matchNoLine[1],
        line: 1,
        signature: matchNoLine[2],
        segment,
      })
    }
  }
  return rows
}

export function RepoMapDrawer({
  workspaceScopeId,
  sessionId,
  mentionedPaths,
  layout,
  overlayMode,
  onOpenPath,
}: RepoMapDrawerProps) {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.repoMapDrawerOpen)
  const setOpen = useAppStore((s) => s.setRepoMapDrawerOpen)
  const sidecarFullWidth = useAppStore((s) => s.sidecarFullWidth)
  const snapshot = useAppStore((s) =>
    workspaceScopeId ? (s.repoMapByScope[workspaceScopeId] ?? null) : null,
  )
  const repoMapError = useAppStore((s) =>
    workspaceScopeId ? (s.repoMapErrorByScope[workspaceScopeId] ?? null) : null,
  )
  const loading = useAppStore((s) =>
    Boolean(workspaceScopeId && s.codeIntelBusyByKey[`repomap:${workspaceScopeId}`]),
  )
  const refreshRepoMap = useAppStore((s) => s.refreshRepoMap)
  const drawerRef = useRef<HTMLElement | null>(null)
  const [measuredNarrow, setMeasuredNarrow] = useState<boolean | null>(null)

  useEffect(() => {
    if (!open || layout !== undefined || overlayMode !== undefined) return
    const parent = drawerRef.current?.parentElement
    if (!parent) return
    const check = () => {
      const w = parent.getBoundingClientRect().width || parent.clientWidth || 0
      if (w > 0) setMeasuredNarrow(w < 720)
    }
    check()
    if (typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver(check)
    ro.observe(parent)
    return () => ro.disconnect()
  }, [open, layout, overlayMode])

  useEffect(() => {
    if (!open || !workspaceScopeId) return
    void refreshRepoMap(workspaceScopeId, { sessionId: sessionId ?? null, mentionedPaths })
  }, [open, workspaceScopeId, sessionId, mentionedPaths, refreshRepoMap])

  const stats = useMemo(() => computeRepoMapTokenStats(snapshot), [snapshot])
  const entries = useMemo(() => {
    const staticRows = parseRepoMapLines(snapshot?.static_segment?.content, 'static_l1')
    const dynamicRows = parseRepoMapLines(snapshot?.dynamic_segment?.content, 'dynamic_l3')
    return [...staticRows, ...dynamicRows]
  }, [snapshot])

  if (!open) return null
  const resolvedLayout: 'inline' | 'bottom' | 'overlay' =
    layout ??
    (overlayMode !== undefined
      ? overlayMode
        ? 'overlay'
        : 'inline'
      : (measuredNarrow ?? !sidecarFullWidth)
        ? 'bottom'
        : 'inline')

  return (
    <aside
      ref={drawerRef}
      data-slot="repo-map-drawer"
      data-repomap-layout={resolvedLayout}
      aria-label={t('p2a.repoMapTitle')}
      className={
        resolvedLayout === 'bottom'
          ? 'flex max-h-[38%] min-h-[160px] w-full shrink-0 flex-col border-t border-line bg-surface'
          : resolvedLayout === 'overlay'
            ? 'absolute inset-y-0 right-0 z-20 flex w-[min(320px,calc(100%-16px))] flex-col border-l border-line bg-surface shadow-[var(--shadow-overlay)]'
            : 'flex w-[320px] shrink-0 flex-col border-l border-line-soft bg-surface'
      }
    >
      <div className="flex items-center justify-between gap-2 border-b border-line-soft px-3 py-2.5">
        <div className="flex min-w-0 items-center gap-1.5">
          <Layers className="size-3.5 shrink-0 text-ink-2" />
          <h3 className="truncate text-[13px] font-semibold text-ink">{t('p2a.repoMapTitle')}</h3>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <Button
            size="xs"
            variant="ghost"
            loading={loading}
            disabled={!workspaceScopeId}
            data-repomap-refresh-btn
            onClick={() => {
              if (workspaceScopeId) {
                void refreshRepoMap(workspaceScopeId, { sessionId: sessionId ?? null, mentionedPaths })
              }
            }}
          >
            <RefreshCw className="size-3" />
          </Button>
          <IconButton label={t('common.close')} size="sm" onClick={() => setOpen(false)}>
            <X className="size-3.5" />
          </IconButton>
        </div>
      </div>

      <div className="flex flex-col gap-2.5 border-b border-line-soft bg-inset px-3 py-2.5">
        <div className="flex items-center justify-between gap-2">
          <Badge variant={snapshot?.used_warm_lsp ? 'ok' : 'neutral'} data-repomap-source-badge>
            <Dot tone={snapshot?.used_warm_lsp ? 'on' : 'off'} />
            {snapshot?.used_warm_lsp ? t('p2a.tierL1Lsp') : t('p2a.tierL0Lexer')}
          </Badge>
          <span
            data-repomap-total-tokens
            className="font-mono text-[11.5px] font-medium text-ink tabular-nums"
          >
            {t('p2a.repoMapTotalTokens', { used: stats.totalTokens, budget: stats.totalBudget })}
          </span>
        </div>

        <div className="flex flex-col gap-1.5 text-[11.5px]">
          <div className="flex items-center justify-between text-ink-2">
            <span>{t('p2a.repoMapStaticL1')}</span>
            <span className="font-mono tabular-nums" data-repomap-static-tokens>
              {t('p2a.repoMapSegmentTokens', { used: stats.staticTokens, budget: stats.staticBudget })}
            </span>
          </div>
          <div
            role="progressbar"
            aria-label={t('p2a.repoMapStaticL1')}
            aria-valuenow={stats.staticTokens}
            aria-valuemin={0}
            aria-valuemax={stats.staticBudget}
            className="h-1.5 w-full overflow-hidden rounded-full bg-hover"
          >
            <div
              className="h-full rounded-full bg-primary transition-[width] duration-150"
              style={{ width: `${stats.staticPct}%` }}
            />
          </div>

          <div className="flex items-center justify-between text-ink-2">
            <span>{t('p2a.repoMapDynamicL3')}</span>
            <span className="font-mono tabular-nums" data-repomap-dynamic-tokens>
              {t('p2a.repoMapSegmentTokens', { used: stats.dynamicTokens, budget: stats.dynamicBudget })}
            </span>
          </div>
          <div
            role="progressbar"
            aria-label={t('p2a.repoMapDynamicL3')}
            aria-valuenow={stats.dynamicTokens}
            aria-valuemin={0}
            aria-valuemax={stats.dynamicBudget}
            className="h-1.5 w-full overflow-hidden rounded-full bg-hover"
          >
            <div
              className="h-full rounded-full bg-orange transition-[width] duration-150"
              style={{ width: `${stats.dynamicPct}%` }}
            />
          </div>
        </div>
      </div>

      <div className="flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto p-2.5">
        {repoMapError && (
          <div
            role="alert"
            data-repomap-error
            className="mb-1 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[12px] text-red-ink ring-1 ring-line"
          >
            {repoMapError}
          </div>
        )}
        {entries.length === 0 ? (
          <div className="rounded-[var(--r-sm)] bg-inset px-3 py-4 text-center text-[12px] text-ink-3">
            {loading ? t('p2a.repoMapLoading') : t('p2a.repoMapEmpty')}
          </div>
        ) : (
          entries.map((row, idx) => (
            <button
              key={`${row.segment}-${row.relPath}-${row.line}-${idx}`}
              type="button"
              data-repomap-entry={row.relPath}
              onClick={() => onOpenPath(row.relPath, row.line)}
              className="hx-focus flex w-full cursor-pointer items-start justify-between gap-2 rounded-[var(--r-sm)] bg-canvas px-2.5 py-1.5 text-left transition-colors hover:bg-hover"
            >
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5">
                  <Badge variant={row.segment === 'static_l1' ? 'info' : 'warn'} shape="sq">
                    {row.segment === 'static_l1'
                      ? t('p2a.repoMapSegmentStaticTag')
                      : t('p2a.repoMapSegmentDynamicTag')}
                  </Badge>
                  <span className="truncate font-mono text-[11.5px] font-medium text-ink">
                    {row.relPath}:{row.line}
                  </span>
                </div>
                <p className="mt-0.5 truncate font-mono text-[11px] text-ink-2">{row.signature}</p>
              </div>
              <ArrowUpRight className="mt-1 size-3 shrink-0 text-ink-3" />
            </button>
          ))
        )}
      </div>
    </aside>
  )
}
