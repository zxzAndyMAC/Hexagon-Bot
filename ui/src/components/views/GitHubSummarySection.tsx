// GitHub PRs, 9-state CheckRunConclusion status lamps, failed check logs & PR Watch section (B1 + B2, <= 380L).
// Exact INV-ADE-28 semantics: ONLY `conclusion === 'success'` renders green; failure/timeout/action_required red;
// cancelled/stale/unknown/neutral/skipped/pending NEVER green.
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  MAX_GITHUB_AUTO_FIX_ATTEMPTS,
  MAX_GITHUB_CHECK_LOG_BYTES,
  type CheckRunConclusion,
  type CheckRunStatus,
  type GitRemoteInfo,
  type WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { checkLogCacheKey } from '@/stores/worktreeGitHubSlice'
import { Icon } from '@/components/Icon'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dot } from '@/components/ui/dot'
import { GitHubAvatar } from '@/components/ui/GitHubAvatar'
import { Switch } from '@/components/ui/switch'

export interface CheckRunLampMeta {
  dot: 'on' | 'err' | 'warn' | 'info' | 'off'
  lamp: 'green' | 'red' | 'amber' | 'muted' | 'info'
  badgeVariant: 'ok' | 'err' | 'warn' | 'neutral' | 'info'
  label: string
  isFailure: boolean
}

function getCheckRunLampMeta(
  status: CheckRunStatus,
  conclusion: CheckRunConclusion | null | undefined,
  t: (k: string) => string,
): CheckRunLampMeta {
  if (conclusion) {
    switch (conclusion) {
      case 'success': return { dot: 'on', lamp: 'green', badgeVariant: 'ok', label: t('git.githubCheckCompleted'), isFailure: false }
      case 'failure': return { dot: 'err', lamp: 'red', badgeVariant: 'err', label: t('git.checkConclusionFailure'), isFailure: true }
      case 'timed_out': return { dot: 'err', lamp: 'red', badgeVariant: 'err', label: t('git.checkConclusionTimedOut'), isFailure: true }
      case 'action_required': return { dot: 'err', lamp: 'red', badgeVariant: 'err', label: t('git.checkConclusionActionRequired'), isFailure: true }
      case 'cancelled': return { dot: 'warn', lamp: 'amber', badgeVariant: 'warn', label: t('git.githubCheckCancelled'), isFailure: false }
      case 'stale': return { dot: 'warn', lamp: 'amber', badgeVariant: 'warn', label: t('git.checkConclusionStale'), isFailure: false }
      case 'unknown': return { dot: 'warn', lamp: 'amber', badgeVariant: 'warn', label: t('git.checkConclusionUnknown'), isFailure: false }
      case 'neutral': return { dot: 'off', lamp: 'muted', badgeVariant: 'neutral', label: t('git.checkConclusionNeutral'), isFailure: false }
      case 'skipped': return { dot: 'off', lamp: 'muted', badgeVariant: 'neutral', label: t('git.checkConclusionSkipped'), isFailure: false }
    }
  }
  switch (status) {
    case 'in_progress': return { dot: 'info', lamp: 'info', badgeVariant: 'info', label: t('git.githubCheckInProgress'), isFailure: false }
    case 'queued': return { dot: 'warn', lamp: 'amber', badgeVariant: 'warn', label: t('git.githubCheckQueued'), isFailure: false }
    case 'cancelled': return { dot: 'off', lamp: 'muted', badgeVariant: 'neutral', label: t('git.githubCheckCancelled'), isFailure: false }
    case 'superseded': return { dot: 'off', lamp: 'muted', badgeVariant: 'neutral', label: t('git.githubCheckSuperseded'), isFailure: false }
    // Fail-closed INV-ADE-28: completed without explicit `success` conclusion NEVER renders green.
    case 'completed': return { dot: 'warn', lamp: 'amber', badgeVariant: 'warn', label: t('git.checkConclusionUnknown'), isFailure: false }
  }
}

export interface GitHubSummarySectionProps {
  scopeId: WorkspaceScopeId
  compact: boolean
  resolvedRemote: GitRemoteInfo | null
  remoteLoaded: boolean
  activeHeadSha: string | null
  canCreatePr: boolean
  onOpenCreatePr: () => void
  onRefresh: () => void
}

export function GitHubSummarySection({
  scopeId,
  compact,
  resolvedRemote,
  remoteLoaded,
  activeHeadSha,
  canCreatePr,
  onOpenCreatePr,
  onRefresh,
}: GitHubSummarySectionProps) {
  const { t } = useTranslation()
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const connectors = useAppStore((s) => s.connectors)
  const githubSummaryByScope = useAppStore((s) => s.githubSummaryByScope)
  const githubLoading = useAppStore((s) => s.githubLoading)
  const githubPrWatchByKey = useAppStore((s) => s.githubPrWatchByKey)
  const githubWatchPendingByKey = useAppStore((s) => s.githubWatchPendingByKey)
  const githubFailedCheckLogsByRunId = useAppStore((s) => s.githubFailedCheckLogsByRunId)
  const githubCheckLogLoadingByRunId = useAppStore((s) => s.githubCheckLogLoadingByRunId)
  const githubCheckLogErrorByRunId = useAppStore((s) => s.githubCheckLogErrorByRunId)
  const fetchGitHubFailedCheckLogs = useAppStore((s) => s.fetchGitHubFailedCheckLogs)
  const watchGitHubPullRequest = useAppStore((s) => s.watchGitHubPullRequest)

  const [expandedLogRuns, setExpandedLogRuns] = useState<Record<string, boolean>>({})

  // Reset expanded failed check logs whenever workspace scope or active head_sha advances.
  const resetLogKey = `${scopeId}:${activeHeadSha ?? ''}`
  const [syncedLogKey, setSyncedLogKey] = useState(resetLogKey)
  if (resetLogKey !== syncedLogKey) {
    setSyncedLogKey(resetLogKey)
    setExpandedLogRuns({})
  }

  const repoSlug = resolvedRemote ? `${resolvedRemote.owner}/${resolvedRemote.repo}` : null
  const isGheHost = Boolean(resolvedRemote && resolvedRemote.host.toLowerCase() !== 'github.com')
  const githubSummary = repoSlug ? (githubSummaryByScope[scopeId] ?? null) : null
  const connectedGitHub = connectors.find((c) => c.kind === 'github' && c.status === 'connected') ?? null

  const handleToggleCheckLogs = (runId: number) => {
    if (!repoSlug) return
    const key = checkLogCacheKey(repoSlug, runId)
    const nextOpen = !expandedLogRuns[key]
    setExpandedLogRuns((prev) => ({ ...prev, [key]: nextOpen }))
    if (nextOpen && !githubFailedCheckLogsByRunId[key] && !githubCheckLogLoadingByRunId[key]) {
      void fetchGitHubFailedCheckLogs({
        workspaceScopeId: scopeId,
        repository: repoSlug,
        runId,
        maxBytes: MAX_GITHUB_CHECK_LOG_BYTES,
        headSha: activeHeadSha,
      })
    }
  }

  return (
    <section className="flex flex-col gap-2" data-slot="github-summary-section">
      <div className="flex flex-wrap items-center justify-between gap-1.5">
        <div className="flex min-w-0 flex-wrap items-center gap-1.5 text-[12px] font-medium text-ink">
          <Icon name="diff" size={13} className="text-ink-2" />
          <span>{t('git.sectionGitHub')}</span>
          {repoSlug && (
            <Badge variant="line" data-github-remote-slug={repoSlug} className="font-mono text-[11px]">
              {repoSlug}
            </Badge>
          )}
          {isGheHost && resolvedRemote && (
            <Badge variant="neutral" data-github-remote-host={resolvedRemote.host} className="font-mono text-[10.5px]">
              {resolvedRemote.host}
            </Badge>
          )}
          {connectedGitHub && (
            <span
              data-github-summary-account
              title={connectedGitHub.account_display ?? connectedGitHub.display_name}
              className={
                compact || !connectedGitHub.account_display
                  ? 'inline-flex shrink-0 items-center'
                  : 'inline-flex min-w-0 items-center gap-1 rounded-full bg-inset py-0.5 pr-2 pl-0.5 text-[11px] font-normal text-ink-2 ring-1 ring-line-soft'
              }
            >
              <GitHubAvatar
                size={20}
                avatarHash={connectedGitHub.avatar_hash}
                handle={connectedGitHub.account_display}
                title={connectedGitHub.account_display ?? connectedGitHub.display_name}
              />
              {!compact && connectedGitHub.account_display && (
                <span className="max-w-[120px] truncate font-mono text-[10.5px] text-ink-2">
                  {connectedGitHub.account_display}
                </span>
              )}
            </span>
          )}
        </div>
        <div className="flex items-center gap-1">
          <Button
            size="xs"
            variant="default"
            disabled={!canCreatePr}
            data-github-create-pr-trigger
            onClick={onOpenCreatePr}
          >
            <Icon name="plus" size={11} />
            {t('git.createPrAction')}
          </Button>
          <Button
            size="xs"
            variant="ghost"
            loading={githubLoading}
            disabled={!repoSlug}
            data-github-refresh-btn
            onClick={onRefresh}
          >
            <Icon name="refresh" size={11} />
            {t('git.githubRefresh')}
          </Button>
        </div>
      </div>

      {remoteLoaded && !resolvedRemote ? (
        <div
          data-slot="github-no-remote"
          className="flex flex-col gap-1 rounded-[var(--r-sm)] bg-inset px-3 py-2.5 text-[11.5px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          <div className="font-medium text-ink">{t('git.noRemoteTitle')}</div>
          <p className="text-ink-3">{t('git.noRemoteGuidance')}</p>
        </div>
      ) : githubSummary ? (
        <div className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5 text-[11.5px] shadow-[inset_0_0_0_1px_var(--line-soft)]">
          <div className="flex flex-wrap items-center gap-1.5">
            {(githubSummary.not_modified_304 || githubSummary.etag_cache_hit) && (
              <Badge variant="neutral" data-github-etag-304>
                {t('git.githubCache304')}
              </Badge>
            )}
            {githubSummary.quota && (
              <Badge variant="line" data-github-quota-budget>
                {t('git.githubQuotaRemaining', {
                  remaining: githubSummary.quota.remaining,
                  limit: githubSummary.quota.limit,
                  pct: Math.round(
                    githubSummary.quota.remaining_percent ??
                      (githubSummary.quota.limit > 0
                        ? (githubSummary.quota.remaining / githubSummary.quota.limit) * 100
                        : 0),
                  ),
                })}
              </Badge>
            )}
          </div>

          {githubSummary.pull_requests.slice(0, compact ? 2 : 5).map((pr) => {
            const watchKey = repoSlug ? `${repoSlug}#${pr.number}` : ''
            const watchState = watchKey ? githubPrWatchByKey[watchKey] : undefined
            const isWatching = Boolean(watchState && watchState.autoFixMaxAttempts > 0)
            const watchBusy = Boolean(watchKey && githubWatchPendingByKey[watchKey])
            const boundSha = watchState?.headSha ?? activeHeadSha
            return (
              <div
                key={pr.number}
                data-github-pr={pr.number}
                className="flex flex-col gap-1.5 rounded-[var(--r-xs)] bg-surface px-2 py-1.5"
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-medium text-ink">
                      #{pr.number} {pr.title}
                    </div>
                    {pr.head_ref && (
                      <div className="truncate font-mono text-[10.5px] text-ink-3">
                        {pr.head_ref} → {pr.base_ref ?? 'main'}
                      </div>
                    )}
                  </div>
                  <Badge variant="neutral">
                    <Dot tone={pr.draft ? 'off' : 'on'} />
                    {pr.draft ? t('git.githubPrDraft') : t('git.githubPrOpen')}
                  </Badge>
                </div>

                {activeSessionId && repoSlug && (
                  <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line-soft pt-1.5 text-[11px] text-ink-2">
                    <label className="inline-flex items-center gap-1.5">
                      <Switch
                        data-github-watch-toggle={pr.number}
                        checked={isWatching}
                        loading={watchBusy}
                        disabled={watchBusy}
                        aria-label={t('git.watchPrAutoFixLabel', { max: MAX_GITHUB_AUTO_FIX_ATTEMPTS })}
                        onCheckedChange={(checked) => {
                          void watchGitHubPullRequest({
                            sessionId: activeSessionId,
                            workspaceScopeId: scopeId,
                            repository: repoSlug,
                            prNumber: pr.number,
                            autoFixMaxAttempts: checked ? MAX_GITHUB_AUTO_FIX_ATTEMPTS : 0,
                            headSha: activeHeadSha,
                          })
                        }}
                      />
                      <span>{t('git.watchPrAutoFixLabel', { max: MAX_GITHUB_AUTO_FIX_ATTEMPTS })}</span>
                    </label>

                    {isWatching && watchState && (
                      <div className="flex items-center gap-1.5">
                        <Badge variant="info" data-github-watch-attempts={pr.number} className="font-mono text-[10.5px]">
                          {t('git.watchPrAttempts', {
                            used: watchState.attemptsUsed,
                            max: watchState.autoFixMaxAttempts,
                          })}
                        </Badge>
                        {boundSha && (
                          <code data-github-watch-sha={pr.number} className="font-mono text-[10.5px] text-ink-3">
                            {boundSha.slice(0, 7)}
                          </code>
                        )}
                      </div>
                    )}
                  </div>
                )}
              </div>
            )
          })}

          {githubSummary.check_runs.length > 0 && (
            <div className="flex flex-col gap-1.5 pt-0.5" data-github-checks>
              {githubSummary.check_runs.map((chk) => {
                const meta = getCheckRunLampMeta(chk.status, chk.conclusion, t)
                const runKey = repoSlug ? checkLogCacheKey(repoSlug, chk.run_id) : String(chk.run_id)
                const isExpanded = Boolean(expandedLogRuns[runKey])
                const logState = githubFailedCheckLogsByRunId[runKey]
                const logLoading = Boolean(githubCheckLogLoadingByRunId[runKey])
                const logError = githubCheckLogErrorByRunId[runKey]
                return (
                  <div
                    key={chk.run_id}
                    data-github-check-row={chk.run_id}
                    className="flex flex-col gap-1.5 rounded-[var(--r-xs)] bg-surface px-2 py-1.5"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-1.5">
                      <Badge
                        variant={meta.badgeVariant}
                        data-github-check={chk.check_name}
                        data-check-conclusion={chk.conclusion ?? 'pending'}
                        data-check-lamp={meta.lamp}
                      >
                        <Dot tone={meta.dot} />
                        {chk.check_name} · {meta.label}
                      </Badge>
                      {meta.isFailure && repoSlug && (
                        <Button
                          size="xs"
                          variant="ghost"
                          loading={logLoading}
                          data-github-check-logs-btn={chk.run_id}
                          onClick={() => handleToggleCheckLogs(chk.run_id)}
                        >
                          <Icon name="logs" size={11} />
                          {isExpanded ? t('git.hideFailedLogs') : t('git.viewFailedLogs')}
                        </Button>
                      )}
                    </div>

                    {isExpanded && (
                      <div
                        data-github-check-logs-panel={chk.run_id}
                        className="flex flex-col gap-1.5 rounded-[var(--r-xs)] bg-inset p-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
                      >
                        {logLoading ? (
                          <div className="text-[11px] text-ink-3">{t('common.loading')}</div>
                        ) : logError ? (
                          <div className="flex items-center justify-between gap-2 text-[11px] text-red-ink" role="alert">
                            <span className="min-w-0 flex-1">{logError}</span>
                            <Button
                              size="xs"
                              variant="default"
                              data-github-check-logs-retry={chk.run_id}
                              onClick={() => {
                                if (repoSlug) {
                                  void fetchGitHubFailedCheckLogs({
                                    workspaceScopeId: scopeId,
                                    repository: repoSlug,
                                    runId: chk.run_id,
                                    maxBytes: MAX_GITHUB_CHECK_LOG_BYTES,
                                    headSha: activeHeadSha,
                                  })
                                }
                              }}
                            >
                              {t('common.retry')}
                            </Button>
                          </div>
                        ) : logState ? (
                          <>
                            <div className="flex items-center justify-between gap-2 text-[10.5px] text-ink-3">
                              <span>{t('git.failedLogsSanitizedHint')}</span>
                              {logState.truncated && (
                                <Badge variant="warn" data-github-check-logs-truncated={chk.run_id}>
                                  {t('git.failedLogsTruncated')}
                                </Badge>
                              )}
                            </div>
                            <pre
                              data-github-check-logs-pre={chk.run_id}
                              className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-[var(--r-xs)] bg-canvas p-2 font-mono text-[11px] text-ink"
                            >
                              {logState.logExcerpt}
                            </pre>
                          </>
                        ) : null}
                      </div>
                    )}
                  </div>
                )
              })}
            </div>
          )}
        </div>
      ) : (
        <div className="rounded-[var(--r-xs)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-3">
          {t('git.githubEmpty')}
        </div>
      )}
    </section>
  )
}
