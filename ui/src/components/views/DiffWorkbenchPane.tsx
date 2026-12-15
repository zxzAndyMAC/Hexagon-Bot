// Wave 3 Turn Diff & Checkpoint Revert Workbench Pane (`GetTurnDiff` + `RevertTurnCheckpoint`).
import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { RotateCcw, RefreshCw, ExternalLink } from 'lucide-react'
import { useAppStore } from '@/store'
import { Button } from '@/components/ui/button'
import { Empty } from '@/components/ui/empty'

export function DiffWorkbenchPane() {
  const { t } = useTranslation()
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const snapshots = useAppStore((s) => s.snapshots)
  const turnDiffBySession = useAppStore((s) => s.turnDiffBySession)
  const loadTurnDiff = useAppStore((s) => s.loadTurnDiff)
  const revertTurnCheckpoint = useAppStore((s) => s.revertTurnCheckpoint)
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile)

  const diff = activeSessionId ? turnDiffBySession[activeSessionId] : null
  const workspace = activeSessionId
    ? snapshots[activeSessionId]?.summary.workspace ?? { kind: 'unbound' as const }
    : { kind: 'unbound' as const }
  const scopeId = workspace.kind !== 'unbound' ? workspace.scope_id : null

  useEffect(() => {
    if (activeSessionId) {
      void loadTurnDiff(activeSessionId, null)
    }
  }, [activeSessionId, loadTurnDiff])

  if (!activeSessionId) {
    return (
      <div className="flex h-full items-center justify-center p-6">
        <Empty icon="diff" title={t('diff.emptyTitle')} desc={t('diff.emptyDesc')} />
      </div>
    )
  }

  return (
    <div data-slot="diff-workbench-pane" className="flex h-full min-h-0 flex-col bg-page text-ink">
      <div className="flex h-10 shrink-0 items-center justify-between border-b border-line-soft bg-surface px-3">
        <div className="flex items-center gap-2 text-[12px]">
          <span className="font-semibold text-ink">{t('diff.title')}</span>
          {diff && (
            <span className="font-mono text-[11px] tabular-nums">
              <span className="text-green-ink">+{diff.total_added_lines}</span>{' '}
              <span className="text-red-ink">-{diff.total_removed_lines}</span>
            </span>
          )}
        </div>
        <div className="flex items-center gap-1.5">
          {diff?.checkpoint_available && diff.turn_id && (
            <Button
              size="xs"
              variant="ghost"
              className="text-red-ink"
              onClick={() => void revertTurnCheckpoint(activeSessionId, diff.turn_id!)}
            >
              <RotateCcw className="size-3" />
              {t('diff.revertCheckpoint')}
            </Button>
          )}
          <Button size="xs" variant="ghost" onClick={() => void loadTurnDiff(activeSessionId, null)}>
            <RefreshCw className="size-3" />
          </Button>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {!diff || diff.files.length === 0 ? (
          <Empty icon="diff" title={t('diff.emptyTitle')} desc={t('diff.emptyDesc')} />
        ) : (
          <div className="flex flex-col gap-3">
            {diff.files.map((file) => (
              <div key={file.relative_path} className="overflow-hidden rounded-[var(--r-card)] bg-surface ring-1 ring-line">
                <div className="flex items-center justify-between border-b border-line-soft bg-inset px-3 py-1.5 text-[12px]">
                  <span className="truncate font-mono text-ink">{file.relative_path}</span>
                  <div className="flex shrink-0 items-center gap-2">
                    <span className="font-mono text-[11px] tabular-nums">
                      <span className="text-green-ink">+{file.added_lines}</span>{' '}
                      <span className="text-red-ink">-{file.removed_lines}</span>
                    </span>
                    {scopeId && (
                      <button
                        type="button"
                        onClick={() => void openWorkspaceFile(activeSessionId, scopeId, file.relative_path)}
                        className="inline-flex cursor-pointer items-center gap-1 text-[11px] text-accent-ink hover:underline"
                      >
                        <ExternalLink className="size-3" />
                        {t('diff.openInIde')}
                      </button>
                    )}
                  </div>
                </div>
                <div className="overflow-x-auto font-mono text-[11.5px] leading-[1.55]">
                  {file.hunks.map((hunk) => (
                    <div key={hunk.hunk_id}>
                      <div className="bg-canvas px-3 py-0.5 text-[11px] text-ink-3">{hunk.header}</div>
                      {hunk.lines.map((ln, idx) => (
                        <div
                          key={idx}
                          className={[
                            'flex px-3 whitespace-pre',
                            ln.kind === 'added'
                              ? 'bg-green-tint/70 text-green-ink'
                              : ln.kind === 'removed'
                                ? 'bg-red-tint/70 text-red-ink'
                                : 'text-ink-2',
                          ].join(' ')}
                        >
                          <span className="w-8 shrink-0 select-none text-right pr-2 text-ink-3">
                            {ln.old_line ?? ''}
                          </span>
                          <span className="w-8 shrink-0 select-none text-right pr-2 text-ink-3">
                            {ln.new_line ?? ''}
                          </span>
                          <span className="w-4 shrink-0 select-none">
                            {ln.kind === 'added' ? '+' : ln.kind === 'removed' ? '-' : ' '}
                          </span>
                          <span>{ln.text}</span>
                        </div>
                      ))}
                    </div>
                  ))}
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}
