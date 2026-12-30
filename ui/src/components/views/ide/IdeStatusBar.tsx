// Lightweight 24px IDE bottom status bar (UX §4.3, D37 neutral surface, 0 new OKLCH tokens).
import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertCircle, AlertTriangle, GitBranch } from 'lucide-react'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'

export interface IdeStatusBarProps {
  branchName: string | null
  headOid?: string | null
  isGitRepo: boolean
  isWorktree?: boolean
  branchSlot?: ReactNode
  problemCount?: number
  errorCount?: number
  warningCount?: number
  problemsOpen?: boolean
  onToggleProblems?: () => void
  cursorLine: number
  cursorCol: number
  showCursor?: boolean
  wordWrap: boolean
  largeFileGuardActive: boolean
  languageLabel: string | null
  hasActiveFile: boolean
  onOpenGotoLine: () => void
  onToggleWordWrap: () => void
}

export function IdeStatusBar({
  branchName,
  headOid,
  isGitRepo,
  isWorktree = false,
  branchSlot,
  problemCount = 0,
  errorCount = 0,
  warningCount = 0,
  problemsOpen = false,
  onToggleProblems,
  cursorLine,
  cursorCol,
  showCursor = true,
  wordWrap,
  largeFileGuardActive,
  languageLabel,
  hasActiveFile,
  onOpenGotoLine,
  onToggleWordWrap,
}: IdeStatusBarProps) {
  const { t } = useTranslation()
  const branchLabel = branchName ?? (headOid ? headOid.slice(0, 7) : null)
  const totalProblems = Math.max(problemCount, errorCount + warningCount)

  return (
    <div
      data-slot="ide-status-bar"
      className="@container flex h-6 shrink-0 items-center justify-between gap-2 overflow-hidden border-t border-line-soft bg-inset px-2.5 text-[11px] text-ink-3 select-none"
    >
      {/* Left: Git Branch / Worktree switcher + Problems toggle */}
      <div className="flex min-w-0 items-center gap-2 overflow-hidden">
        {branchSlot ? (
          branchSlot
        ) : isGitRepo && branchLabel ? (
          <Tooltip>
            <TooltipTrigger asChild>
              <span
                data-ide-status-branch
                tabIndex={0}
                className="inline-flex h-[22px] min-w-0 max-w-[200px] items-center gap-1 rounded-[var(--r-xs)] px-1.5 text-ink-2"
              >
                <GitBranch className="size-3 shrink-0 text-ink-3" aria-hidden="true" />
                <span className="truncate font-mono">{branchLabel}</span>
                {isWorktree && (
                  <span className="shrink-0 rounded-[4px] bg-hover-2 px-1 py-px font-mono text-[9.5px] text-ink-2">
                    wt
                  </span>
                )}
              </span>
            </TooltipTrigger>
            <TooltipContent side="top">{branchLabel}</TooltipContent>
          </Tooltip>
        ) : (
          <span data-ide-status-non-git className="inline-flex min-w-0 items-center gap-1 px-1 text-ink-3">
            <GitBranch className="size-3 shrink-0 opacity-60" aria-hidden="true" />
            <span className="truncate">{t('ide.nonGitRepo')}</span>
          </span>
        )}

        {onToggleProblems ? (
          <button
            type="button"
            data-ide-status-problems
            aria-pressed={problemsOpen}
            aria-label={t('ide.problemsToggleAria', { errors: errorCount, warnings: warningCount })}
            onClick={onToggleProblems}
            className={[
              'hx-focus inline-flex h-[20px] shrink-0 cursor-pointer items-center gap-1.5 rounded-[4px] px-1.5 font-mono text-[11px] tabular-nums transition-colors hover:bg-hover',
              problemsOpen
                ? 'bg-hover-2 text-ink'
                : totalProblems > 0
                  ? 'text-ink-2'
                  : 'text-ink-3 opacity-75',
            ].join(' ')}
          >
            <span className={errorCount > 0 ? 'inline-flex items-center gap-0.5 text-red-ink' : 'inline-flex items-center gap-0.5'}>
              <AlertCircle className="size-3 shrink-0" aria-hidden="true" />
              <span>{errorCount}</span>
            </span>
            <span className="inline-flex items-center gap-0.5">
              <AlertTriangle className="size-3 shrink-0" aria-hidden="true" />
              <span>{warningCount}</span>
            </span>
          </button>
        ) : (
          totalProblems > 0 && (
            <span
              data-ide-status-problems
              className="inline-flex shrink-0 items-center gap-1 font-mono tabular-nums text-ink-2"
            >
              <AlertTriangle className="size-3 shrink-0" aria-hidden="true" />
              <span>{totalProblems}</span>
            </span>
          )
        )}
      </div>

      {/* Right: Cursor, Indent, Encoding, Wrap, Large-File Guard, Language */}
      <div className="flex shrink-0 items-center gap-3 font-mono text-[11px] text-ink-3 tabular-nums">
        {largeFileGuardActive && (
          <Tooltip>
            <TooltipTrigger asChild>
              <span
                data-ide-status-large-guard
                tabIndex={0}
                className="inline-flex items-center rounded-[var(--r-xs)] bg-hover px-1.5 py-0.5 font-sans text-[10.5px] text-ink-2"
              >
                {t('ide.largeFileGuardBadge')}
              </span>
            </TooltipTrigger>
            <TooltipContent side="top">{t('ide.largeFileGuardTooltip')}</TooltipContent>
          </Tooltip>
        )}

        {hasActiveFile && (
          <>
            {showCursor && (
              <button
                type="button"
                data-ide-status-cursor
                onClick={onOpenGotoLine}
                className="hx-focus shrink-0 cursor-pointer rounded-[4px] px-1 hover:bg-hover hover:text-ink"
              >
                {t('ide.statusCursor', { line: cursorLine, col: cursorCol })}
              </button>
            )}
            <span className="hidden @[520px]:inline">{t('ide.statusSpaces', { count: 2 })}</span>
            <span className="hidden @[420px]:inline">UTF-8</span>
            <button
              type="button"
              data-ide-status-wrap
              disabled={largeFileGuardActive}
              onClick={onToggleWordWrap}
              className="hx-focus cursor-pointer rounded-[4px] px-1 font-sans hover:bg-hover hover:text-ink disabled:cursor-not-allowed disabled:opacity-55"
            >
              {largeFileGuardActive || !wordWrap ? t('ide.wordWrapOff') : t('ide.wordWrapOn')}
            </button>
            {languageLabel && (
              <span data-ide-status-lang className="font-sans text-ink-3">
                {languageLabel}
              </span>
            )}
          </>
        )}
      </div>
    </div>
  )
}
