// V38-UI-GIT-SEARCH Workspace Problems Panel (D37 neutral, 0 new OKLCH tokens).
// Severity filter (All | Errors | Warnings), optional collapsible AI root-cause summary card,
// file-grouped diagnostics, and click-to-jump (rel_path, line, col) into IdeEditorPane.
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertCircle, AlertTriangle, ChevronDown, ChevronRight, Info, RefreshCw, Sparkles, X } from 'lucide-react'
import type { SessionId, WorkspaceDiagnosticEntry, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { selectGitSearchBucket } from '@/stores/gitSearchSlice'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { Badge } from '@/components/ui/badge'
import { IconButton } from '@/components/ui/icon-button'

export type ProblemsSeverityFilter = 'all' | 'error' | 'warning'

export interface WorkspaceProblemsPanelProps {
  sessionId: SessionId | null
  scopeId: WorkspaceScopeId | null
  onClose: () => void
}

export function WorkspaceProblemsPanel({ sessionId, scopeId, onClose }: WorkspaceProblemsPanelProps) {
  const { t } = useTranslation()
  const gitSearchByScope = useAppStore((s) => s.gitSearchByScope)
  const refreshWorkspaceDiagnostics = useAppStore((s) => s.refreshWorkspaceDiagnostics)
  const openFileAtLocation = useAppStore((s) => s.openFileAtLocation)

  const bucket = selectGitSearchBucket(gitSearchByScope, scopeId)
  const snapshot = bucket.diagnostics
  const entries = useMemo(() => snapshot?.diagnostics ?? [], [snapshot])

  const [filter, setFilter] = useState<ProblemsSeverityFilter>('all')
  const [summaryOpen, setSummaryOpen] = useState(true)

  const errorCount = snapshot?.error_count ?? entries.filter((e) => (e.severity ?? 'error') === 'error').length
  const warningCount = snapshot?.warning_count ?? entries.filter((e) => e.severity === 'warning').length

  const filtered = useMemo(() => {
    if (filter === 'all') return entries
    return entries.filter((e) => (e.severity ?? 'error') === filter)
  }, [entries, filter])

  const grouped = useMemo(() => {
    const map = new Map<string, WorkspaceDiagnosticEntry[]>()
    for (const item of filtered) {
      const list = map.get(item.rel_path)
      if (list) list.push(item)
      else map.set(item.rel_path, [item])
    }
    return [...map.entries()]
  }, [filtered])

  return (
    <section
      data-slot="workspace-problems-panel"
      aria-label={t('ide.problemsTitle')}
      className="flex h-[200px] shrink-0 flex-col border-t border-line bg-page text-ink"
    >
      {/* Header Bar */}
      <div className="flex h-8 shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-inset px-2.5">
        <div className="flex items-center gap-2">
          <span className="text-[11.5px] font-medium text-ink">{t('ide.problemsTitle')}</span>
          <div
            role="group"
            aria-label={t('ide.problemsFilterAria')}
            className="inline-flex items-center gap-0.5 rounded-[6px] bg-surface p-0.5 ring-1 ring-line-soft"
          >
            {(
              [
                { id: 'all', label: t('ide.problemsFilterAll'), count: entries.length },
                { id: 'error', label: t('ide.problemsFilterErrors'), count: errorCount },
                { id: 'warning', label: t('ide.problemsFilterWarnings'), count: warningCount },
              ] as const
            ).map((opt) => (
              <button
                key={opt.id}
                type="button"
                data-problems-filter={opt.id}
                aria-pressed={filter === opt.id}
                onClick={() => setFilter(opt.id)}
                className={[
                  'hx-focus inline-flex h-5 cursor-pointer items-center gap-1 rounded-[4px] px-1.5 text-[11px] transition-colors',
                  filter === opt.id ? 'bg-hover-2 font-medium text-ink' : 'text-ink-3 hover:text-ink',
                ].join(' ')}
              >
                <span>{opt.label}</span>
                <span className="font-mono text-[10px] tabular-nums">{opt.count}</span>
              </button>
            ))}
          </div>
          {snapshot?.truncated && (
            <Badge variant="neutral" className="h-[18px] px-1.5 text-[10px]">
              {t('ide.searchTruncated')}
            </Badge>
          )}
        </div>

        <div className="flex items-center gap-0.5">
          <IconButton
            size="sm"
            data-problems-refresh
            disabled={!scopeId || bucket.diagnosticsLoading}
            label={t('ide.problemsRefresh')}
            onClick={() => {
              if (scopeId) void refreshWorkspaceDiagnostics(scopeId)
            }}
            className="size-6"
          >
            <RefreshCw className={bucket.diagnosticsLoading ? 'hx-spin size-3' : 'size-3'} />
          </IconButton>
          <IconButton
            size="sm"
            data-problems-close
            label={t('common.close')}
            onClick={onClose}
            className="size-6"
          >
            <X className="size-3.5" />
          </IconButton>
        </div>
      </div>

      {/* Body */}
      <div className="min-h-0 flex-1 overflow-y-auto p-2">
        {snapshot?.root_cause_summary && (
          <div
            data-problems-root-cause
            className="mb-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-1.5 ring-1 ring-line-soft"
          >
            <button
              type="button"
              data-problems-root-cause-toggle
              aria-expanded={summaryOpen}
              onClick={() => setSummaryOpen((v) => !v)}
              className="hx-focus flex w-full cursor-pointer items-center gap-1.5 text-left text-[11px] font-medium text-ink-2"
            >
              {summaryOpen ? <ChevronDown className="size-3 shrink-0" /> : <ChevronRight className="size-3 shrink-0" />}
              <Sparkles className="size-3 shrink-0 text-ink-3" />
              <span>{t('ide.problemsRootCauseTitle')}</span>
            </button>
            {summaryOpen && (
              <p className="mt-1 pl-4 text-[11.5px] leading-relaxed text-ink-2">{snapshot.root_cause_summary}</p>
            )}
          </div>
        )}

        {grouped.length === 0 ? (
          <div data-problems-empty className="py-6 text-center text-[12px] text-ink-3">
            {t('ide.problemsEmpty')}
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            {grouped.map(([relPath, items]) => {
              const fileName = relPath.split('/').pop() ?? relPath
              return (
                <div key={relPath} data-problems-group={relPath} className="flex flex-col gap-0.5">
                  <div className="flex items-center gap-1.5 px-1 text-[11.5px] font-medium text-ink">
                    <FileTypeIcon name={fileName} kind="file" size={13} />
                    <span className="truncate font-mono">{relPath}</span>
                    <span className="rounded-full bg-inset px-1.5 font-mono text-[10px] text-ink-3 tabular-nums">
                      {items.length}
                    </span>
                  </div>

                  <div className="flex flex-col pl-4">
                    {items.map((d, idx) => {
                      const sev = d.severity ?? 'error'
                      return (
                        <button
                          key={`${d.rel_path}:${d.line}:${d.column}:${idx}`}
                          type="button"
                          data-problems-item={`${d.rel_path}:${d.line}:${d.column}`}
                          data-problems-severity={sev}
                          onClick={() => {
                            if (sessionId && scopeId) {
                              void openFileAtLocation(sessionId, scopeId, d.rel_path, d.line, d.column)
                            }
                          }}
                          className="hx-focus flex w-full cursor-pointer items-start gap-2 rounded-[5px] px-2 py-1 text-left text-[11.5px] text-ink-2 hover:bg-hover hover:text-ink"
                        >
                          {sev === 'error' ? (
                            <AlertCircle className="mt-0.5 size-3.5 shrink-0 text-red-ink" aria-hidden="true" />
                          ) : sev === 'warning' ? (
                            <AlertTriangle className="mt-0.5 size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
                          ) : (
                            <Info className="mt-0.5 size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
                          )}
                          <span className="min-w-0 flex-1 break-words text-ink">{d.message}</span>
                          {d.code && (
                            <span className="shrink-0 font-mono text-[10.5px] text-ink-3">{d.code}</span>
                          )}
                          <span className="shrink-0 font-mono text-[10.5px] text-ink-3 tabular-nums">
                            {d.line}:{d.column}
                          </span>
                        </button>
                      )
                    })}
                  </div>
                </div>
              )
            })}
          </div>
        )}
      </div>
    </section>
  )
}
