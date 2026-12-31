// D36-3 + §1.2 + §1.3 Rich Harness Tool Receipt Cards (D37 neutral cards, neutral 12px running spinner,
// collapsible Explore/FileEdit/Bash/MCP, outcome_unknown 6px orange dot + 2px left stripe,
// and inline Approval anti-double-click lock + safe Reject-first focus for dangerous actions).
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Ban, Check, CircleMinus, XCircle } from 'lucide-react'
import type {
  SessionId,
  SessionPermissionMode,
  ToolApprovalResolution,
  ToolReceiptPayload,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import {
  cleanAffectedTargetSummary,
  extractToolExitCode,
  isApprovalClosedWithoutAuthMessage,
  localizeToolActionName,
  localizeToolReceiptSummary,
  matchSystemRejectionMessage,
} from '@/lib/formatProtocolError'
import { Icon } from '@/components/Icon'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { GuardianReviewMeta } from './GuardianReviewMeta'

function extractFirstDiffLine(diffExcerpt?: string | null): number | undefined {
  if (!diffExcerpt) return undefined
  const m = /@@\s+-\d+(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@/.exec(diffExcerpt)
  if (!m) return undefined
  const n = Number(m[1])
  return Number.isFinite(n) && n > 0 ? n : undefined
}

export interface RichToolReceiptCardProps {
  receipt: ToolReceiptSummary
  turnId: string
  sessionId: SessionId | null
  effectivePermissionMode?: SessionPermissionMode | null
  workspaceBound?: boolean
  forcedExpanded?: boolean
  highlighted?: boolean
  resolvingApprovalId?: string | null
  onOpenFile?: (relPath: string, line?: number) => void
  onResolveApproval?: (args: {
    sessionId: SessionId
    approvalId: string
    resolution: ToolApprovalResolution
    requiresHostReceipt: boolean
  }) => Promise<unknown>
}

export function RichToolReceiptCard({
  receipt,
  turnId,
  sessionId,
  effectivePermissionMode,
  workspaceBound,
  forcedExpanded = false,
  highlighted = false,
  resolvingApprovalId = null,
  onOpenFile,
  onResolveApproval,
}: RichToolReceiptCardProps) {
  const { t } = useTranslation()
  const payload = receipt.payload ?? null
  const isPendingApproval = payload?.kind === 'approval' && payload.resolution == null
  const [expanded, setExpanded] = useState(Boolean(forcedExpanded || isPendingApproval))
  const isOpen = forcedExpanded || isPendingApproval || expanded
  const isRunning = receipt.status === 'running'
  const isFailed = receipt.status === 'failed'
  const isApprovalClosedWithTurn =
    isFailed &&
    isApprovalClosedWithoutAuthMessage(receipt.summary) &&
    (payload == null || (payload.kind === 'approval' && payload.resolution === 'rejected'))
  const isUserRejected =
    isFailed &&
    payload?.kind === 'approval' &&
    payload.resolution === 'rejected' &&
    !isApprovalClosedWithTurn
  const isApprovedResolution =
    payload?.kind === 'approval' &&
    (payload.resolution === 'approved_once' || payload.resolution === 'approved_session')
  const isApprovedThenFailed = isFailed && isApprovedResolution
  const isExecutionFailed = isFailed && !isUserRejected && !isApprovalClosedWithTurn
  const isUnknown = receipt.status === 'outcome_unknown'
  const failedExitCode = isExecutionFailed ? extractToolExitCode(receipt.summary) : null
  const hasNonZeroFailedExitCode = failedExitCode !== null && failedExitCode !== 0

  const statusText =
    receipt.status === 'committed'
      ? t('chat.toolStatusCommitted')
      : isApprovalClosedWithTurn
        ? t('toolCard.approvalClosedWithTurn')
        : isUserRejected
          ? t('toolCard.rejected')
          : isExecutionFailed
            ? hasNonZeroFailedExitCode
              ? t('toolCard.executionFailedExitCode', { code: failedExitCode })
              : isApprovedThenFailed
                ? t('toolCard.executionFailed')
                : t('chat.toolStatusFailed')
            : isUnknown
              ? t('chat.toolStatusUnknown')
              : t('chat.toolStatusRunning')

  const isGenericApprovalSummary =
    !receipt.summary.trim() ||
    /^(?:Native workspace (?:edit|command)|Requires user approval|Awaiting user approval|Tool approval)/i.test(
      receipt.summary.trim(),
    )
  const isActionTargetTool =
    receipt.tool_name === 'native_write' ||
    receipt.tool_name === 'native_command' ||
    (payload?.kind === 'approval' &&
      (payload.tool_name === 'native_write' ||
        payload.tool_name === 'native_command' ||
        isGenericApprovalSummary))

  const cleanedNativeTarget = isActionTargetTool
    ? cleanAffectedTargetSummary(
        receipt.affected_target || (payload?.kind === 'approval' ? payload.target : ''),
      )
    : ''

  const rejectionProbe =
    receipt.tool_name === 'native_permission_denied'
      ? `${receipt.tool_name}: ${receipt.summary}`
      : receipt.summary
  const permissionHintCtx =
    effectivePermissionMode !== undefined || workspaceBound !== undefined
      ? { effectivePermissionMode, workspaceBound }
      : undefined
  const systemRejection =
    isFailed || receipt.tool_name === 'native_permission_denied'
      ? matchSystemRejectionMessage(rejectionProbe, permissionHintCtx)
      : null

  const localizedSummary = localizeToolReceiptSummary(receipt.summary, {
    toolName: receipt.tool_name,
    failed: isFailed,
    approved: isApprovedResolution,
    omitExitCodePrefix: hasNonZeroFailedExitCode,
    workspaceBound,
  })

  const displayToolName = localizeToolActionName(receipt.tool_name)

  const displaySummary = systemRejection
    ? systemRejection.title
    : isUserRejected && receipt.summary.trim() === 'User denied tool execution'
      ? t('toolCard.rejectedByUser')
      : !isExecutionFailed && cleanedNativeTarget
        ? cleanedNativeTarget
        : localizedSummary

  const isApprovedFailedCommand =
    isApprovedThenFailed &&
    (receipt.tool_name === 'native_command' || payload?.tool_name === 'native_command')

  const isCommandReceipt =
    receipt.tool_name === 'native_command' || receipt.tool_name === 'run_shell'
  const cleanedAffectedTarget = receipt.affected_target
    ? cleanAffectedTargetSummary(receipt.affected_target) || receipt.affected_target
    : ''
  const commandDisplayTarget = cleanedAffectedTarget.replace(/^\$\s+/, '')

  const isShadowDiffReceipt = Boolean(receipt.call_id?.startsWith('shadow-diff-'))

  const headerIcon =
    payload?.kind === 'explore'
      ? 'search'
      : payload?.kind === 'file_edit' || isShadowDiffReceipt
        ? 'edit'
        : payload?.kind === 'mcp'
          ? 'plug'
          : isApprovedFailedCommand
            ? 'terminal'
            : payload?.kind === 'approval'
              ? 'shield'
              : 'terminal'

  return (
    <div
      data-tier="write_or_command_card"
      data-tool-status={receipt.status}
      data-tool-call-id={receipt.call_id}
      data-tool-turn-id={turnId}
      data-tool-payload-kind={payload?.kind ?? 'generic'}
      data-tool-header-icon={headerIcon}
      data-tool-expanded={isOpen ? 'true' : 'false'}
      data-tool-highlighted={highlighted ? 'true' : undefined}
      data-tool-approval-closed={isApprovalClosedWithTurn ? 'true' : undefined}
      className={[
        'hx-enter-subtle rounded-[var(--r-card)] bg-inset ring-1 ring-line-soft transition-shadow duration-150',
        highlighted ? 'ring-2 ring-[var(--orange)] shadow-[var(--focus-ring)]' : '',
      ].join(' ')}
    >
      <button
        type="button"
        aria-expanded={isOpen}
        onClick={() => setExpanded((v) => !v)}
        className="hx-focus flex w-full cursor-pointer items-center gap-2 rounded-[var(--r-card)] px-3 py-2 text-left text-[12.5px] transition-colors hover:bg-hover/70"
      >
        {/* §1.2 Neutral status indicator: running 12px ink spinner / done neutral Check / system-closed neutral CircleMinus / user rejected neutral Ban / execution failed red / unknown 6px orange dot */}
        {isRunning ? (
          <span
            aria-hidden="true"
            data-tool-running-spinner
            className="size-3 shrink-0 animate-[hx-spin_0.8s_linear_infinite] rounded-full border-[1.5px] border-line-strong border-t-ink"
          />
        ) : isUnknown ? (
          <span aria-hidden="true" className="size-1.5 shrink-0 rounded-full bg-orange" />
        ) : isApprovalClosedWithTurn ? (
          <CircleMinus className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
        ) : isUserRejected ? (
          <Ban className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
        ) : isExecutionFailed ? (
          <XCircle className="size-3.5 shrink-0 text-red-ink" aria-hidden="true" />
        ) : (
          <Check className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
        )}
        <Icon name={headerIcon} size={13} className="shrink-0 text-ink-3" />
        <span className="text-[12px] font-medium text-ink">{displayToolName}</span>
        <span
          className={[
            'min-w-0 flex-1 truncate',
            isRunning
              ? 'hx-thinking-shimmer'
              : isUserRejected || isApprovalClosedWithTurn
                ? 'text-ink-3'
                : isExecutionFailed
                  ? 'text-red-ink'
                  : 'text-ink-2',
          ].join(' ')}
        >
          {displaySummary}
        </span>
        {payload?.kind === 'file_edit' && (
          <span className="shrink-0 font-mono text-[11px] tabular-nums">
            <span className="text-green-ink">+{payload.added}</span>{' '}
            <span className="text-red-ink">-{payload.removed}</span>
          </span>
        )}
        <span
          className={[
            'inline-flex shrink-0 items-center gap-1 rounded-full bg-surface px-2 py-0.5 text-[11px] font-medium ring-1 ring-line-soft',
            isExecutionFailed ? 'text-red-ink' : 'text-ink-2',
          ].join(' ')}
        >
          {statusText}
        </span>
        <Icon name={isOpen ? 'chevron-up' : 'chevron-down'} size={13} className="shrink-0 text-ink-3" />
      </button>

      {isOpen && (
        <div
          data-tool-details={receipt.call_id}
          className="border-t border-line-soft bg-surface/60 px-3 py-2 text-[12px] text-ink-2"
        >
          {payload ? (
            <PayloadBody
              payload={payload}
              callId={receipt.call_id}
              sessionId={sessionId}
              resolvingApprovalId={resolvingApprovalId}
              approvalClosedWithTurn={isApprovalClosedWithTurn}
              executionFailureDetail={isApprovedThenFailed ? localizedSummary : null}
              onOpenFile={onOpenFile}
              onResolveApproval={onResolveApproval}
            />
          ) : (
            <>
              {receipt.tool_name === 'native_permission_denied' ? (
                receipt.affected_target?.trim() ? (
                  <code
                    data-tool-rejection-preview
                    className="mb-1.5 block break-all rounded-[var(--r-xs)] bg-page px-2 py-1 font-mono text-[11.5px] text-ink"
                  >
                    {receipt.affected_target.trim()}
                  </code>
                ) : null
              ) : (
                receipt.affected_target &&
                (isCommandReceipt ? (
                  <code
                    data-tool-command-target
                    className="mb-1.5 block break-all rounded-[var(--r-xs)] bg-page px-2 py-1 font-mono text-[11.5px] text-ink"
                  >
                    $ {commandDisplayTarget}
                  </code>
                ) : (
                  <div className="mb-1 flex items-center gap-1.5 font-mono text-[11.5px]">
                    <FileTypeIcon name={cleanedAffectedTarget} kind="file" size={13} />
                    {onOpenFile ? (
                      <button
                        type="button"
                        onClick={() => onOpenFile(cleanedAffectedTarget)}
                        className="hx-focus cursor-pointer text-left underline decoration-line hover:text-ink"
                      >
                        {cleanedAffectedTarget}
                      </button>
                    ) : (
                      <span>{cleanedAffectedTarget}</span>
                    )}
                  </div>
                ))
              )}
              {systemRejection ? (
                <div
                  data-tool-system-rejection
                  className="flex flex-col gap-1 text-[12px] leading-relaxed"
                >
                  <div data-tool-system-rejection-title className="font-medium text-ink">
                    {systemRejection.title}
                  </div>
                  {systemRejection.reason && (
                    <div data-tool-system-rejection-reason className="text-ink-2">
                      {systemRejection.reason}
                    </div>
                  )}
                </div>
              ) : (
                <div className="text-[12px] leading-relaxed text-ink-2">
                  {isApprovalClosedWithTurn
                    ? t('toolCard.approvalClosedWithTurnHint')
                    : localizedSummary}
                </div>
              )}
              {receipt.tool_name !== 'native_permission_denied' &&
                receipt.tool_name !== 'native' &&
                (receipt.tool_name !== displayToolName ||
                  (receipt.affected_target && cleanAffectedTargetSummary(receipt.affected_target) !== receipt.affected_target.trim())) && (
                <details
                  data-slot="tool-technical-details"
                  className="mt-2 rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11px] text-ink-3 ring-1 ring-line-soft"
                >
                  <summary className="cursor-pointer select-none font-medium text-ink-2">
                    {t('common.technicalDetails')}
                  </summary>
                  <div className="mt-1.5 flex flex-col gap-1 font-mono text-[11px] text-ink-3">
                    <div>{receipt.tool_name}</div>
                    <div>{receipt.call_id}</div>
                    {receipt.affected_target && <div className="break-all">{receipt.affected_target}</div>}
                  </div>
                </details>
              )}
            </>
          )}

          {isUnknown && (
            <div
              role="alert"
              className="mt-2 flex items-start gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-2.5 py-2 text-[12px] text-ink-2 ring-1 ring-line-soft"
            >
              <Icon name="warn" size={14} className="mt-0.5 shrink-0 text-orange-ink" />
              <span>
                {t(
                  workspaceBound === false
                    ? 'chat.toolOutcomeUnknownHintUnbound'
                    : 'chat.toolOutcomeUnknownHint',
                )}
              </span>
            </div>
          )}
        </div>
      )}
    </div>
  )
}

const MAX_VISIBLE_APPROVAL_PATHS = 8

function parseApprovalBatchPaths(
  toolName: string,
  target: string,
): { paths: string[]; trailingMoreCount: number } {
  const trimmed = target.trim()
  if (!trimmed) return { paths: [], trailingMoreCount: 0 }
  const moreMatch = trimmed.match(/\s*\(\+(\d+)\s+more\)\s*$/)
  const trailingMoreCount = moreMatch ? Number(moreMatch[1]) || 0 : 0
  const body = moreMatch ? trimmed.slice(0, moreMatch.index).trim() : trimmed
  const looksMultiTarget =
    toolName === 'native_write' ||
    moreMatch !== null ||
    (body.includes(', ') &&
      body
        .split(/,\s+/)
        .filter(Boolean)
        .every((seg) => seg.includes('/') || /\.[a-z0-9]{1,8}$/i.test(seg)))
  if (!looksMultiTarget) {
    return { paths: [body], trailingMoreCount }
  }
  const parts = body
    .split(/,\s+/)
    .map((p) => p.trim())
    .filter(Boolean)
  return { paths: parts.length > 0 ? parts : [body], trailingMoreCount }
}

function PayloadBody({
  payload,
  callId,
  sessionId,
  resolvingApprovalId,
  approvalClosedWithTurn = false,
  executionFailureDetail,
  onOpenFile,
  onResolveApproval,
}: {
  payload: ToolReceiptPayload
  callId: string
  sessionId: SessionId | null
  resolvingApprovalId: string | null
  approvalClosedWithTurn?: boolean
  executionFailureDetail?: string | null
  onOpenFile?: (relPath: string, line?: number) => void
  onResolveApproval?: RichToolReceiptCardProps['onResolveApproval']
}) {
  const { t } = useTranslation()
  const [clickedResolution, setClickedResolution] = useState<ToolApprovalResolution | null>(null)
  const [showAllPaths, setShowAllPaths] = useState(false)
  const rejectBtnRef = useRef<HTMLButtonElement | null>(null)

  const isApproval = payload.kind === 'approval'
  const isDangerousPending =
    isApproval &&
    payload.resolution == null &&
    (payload.requires_host_approval_receipt || payload.tier === 'l3' || payload.tier === 'l2')

  // §1.3 Safe default focus: dangerous approval cards place initial focus on Reject/Cancel.
  useEffect(() => {
    if (!isDangerousPending) return
    if (typeof document === 'undefined') return
    // Do not steal focus from the active composer textarea while the user is typing.
    const active = document.activeElement
    if (active && active.tagName === 'TEXTAREA') return
    rejectBtnRef.current?.focus({ preventScroll: true })
  }, [isDangerousPending])

  if (payload.kind === 'explore') {
    return (
      <div className="flex flex-col gap-1.5" data-tool-payload="explore">
        <div className="flex flex-wrap items-center gap-2 font-mono text-[11.5px]">
          <Badge variant="neutral">{payload.op}</Badge>
          {payload.path &&
            (onOpenFile ? (
              <button
                type="button"
                data-tool-open-file={payload.path}
                onClick={() => onOpenFile(payload.path!)}
                className="hx-focus inline-flex cursor-pointer items-center gap-1 text-ink underline decoration-line hover:text-accent-ink"
              >
                <FileTypeIcon name={payload.path} kind="file" size={12} />
                <span>{payload.path}</span>
              </button>
            ) : (
              <span className="text-ink">{payload.path}</span>
            ))}
          {payload.pattern && <span className="text-ink-3">/{payload.pattern}/</span>}
          {payload.match_count != null && (
            <span className="text-ink-3 tabular-nums">
              {t('toolCard.matchesCount', { count: payload.match_count })}
            </span>
          )}
        </div>
        {payload.excerpt && (
          <pre className="m-0 max-h-36 overflow-auto rounded-[var(--r-xs)] bg-page p-2 font-mono text-[11px] leading-[1.5] text-ink">
            {payload.excerpt}
          </pre>
        )}
      </div>
    )
  }

  if (payload.kind === 'file_edit') {
    const firstLine = extractFirstDiffLine(payload.diff_excerpt)
    const diffLines = payload.diff_excerpt ? payload.diff_excerpt.split('\n') : []
    return (
      <div className="flex flex-col gap-1.5" data-tool-payload="file_edit">
        <div className="flex items-center justify-between gap-2 font-mono text-[11.5px]">
          <div className="flex min-w-0 items-center gap-1.5">
            <FileTypeIcon name={payload.path} kind="file" size={13} />
            {onOpenFile ? (
              <button
                type="button"
                data-tool-open-file={payload.path}
                data-tool-open-line={firstLine ?? ''}
                onClick={() => onOpenFile(payload.path, firstLine)}
                className="hx-focus truncate cursor-pointer text-left text-ink underline decoration-line hover:text-accent-ink"
              >
                {firstLine ? `${payload.path}:${firstLine}` : payload.path}
              </button>
            ) : (
              <span className="truncate text-ink">{payload.path}</span>
            )}
          </div>
          <span className="shrink-0 tabular-nums">
            <span className="text-green-ink">+{payload.added}</span>{' '}
            <span className="text-red-ink">-{payload.removed}</span>
          </span>
        </div>
        {diffLines.length > 0 && (
          <div
            data-tool-diff-excerpt
            className="max-h-48 overflow-auto rounded-[var(--r-xs)] bg-page font-mono text-[11px] leading-[1.45] ring-1 ring-line-soft"
          >
            {diffLines.map((line, idx) => {
              const isAdd = line.startsWith('+') && !line.startsWith('+++')
              const isDel = line.startsWith('-') && !line.startsWith('---')
              const isHunk = line.startsWith('@@')
              return (
                <div
                  key={idx}
                  className={[
                    'whitespace-pre px-2 py-0.5',
                    isAdd
                      ? 'bg-green-tint/70 text-green-ink'
                      : isDel
                        ? 'bg-red-tint/70 text-red-ink'
                        : isHunk
                          ? 'bg-inset text-ink-3'
                          : 'text-ink-2',
                  ].join(' ')}
                >
                  {line}
                </div>
              )
            })}
          </div>
        )}
      </div>
    )
  }

  if (payload.kind === 'bash') {
    // Strictly never coerce null/undefined exit_code to 0!
    const hasExit = payload.exit_code !== null && payload.exit_code !== undefined
    const isNonZero = hasExit && payload.exit_code !== 0
    const exitLabel = hasExit
      ? t('toolCard.exitCode', { code: payload.exit_code })
      : t('toolCard.exitUnknown')

    return (
      <div className="flex flex-col gap-1.5" data-tool-payload="bash">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <code className="min-w-0 flex-1 truncate rounded-[var(--r-xs)] bg-page px-2 py-1 font-mono text-[11.5px] text-ink">
            $ {payload.command}
          </code>
          <div className="flex shrink-0 items-center gap-1.5">
            <span
              data-bash-exit-badge={hasExit ? String(payload.exit_code) : 'unknown'}
              className={[
                'inline-flex h-[22px] items-center gap-1.5 rounded-full bg-surface px-2 font-mono text-[11px] font-medium ring-1 ring-line-soft',
                isNonZero ? 'text-red-ink' : 'text-ink-2',
              ].join(' ')}
            >
              {!hasExit && <span className="size-1.5 rounded-full bg-orange" aria-hidden="true" />}
              {exitLabel}
            </span>
            {payload.duration_ms != null && (
              <span className="font-mono text-[10.5px] text-ink-3 tabular-nums">{payload.duration_ms}ms</span>
            )}
          </div>
        </div>
        {payload.cwd && <div className="font-mono text-[10.5px] text-ink-3">cwd: {payload.cwd}</div>}
        {payload.stdout_tail && (
          <pre className="m-0 max-h-36 overflow-auto rounded-[var(--r-xs)] bg-page p-2 font-mono text-[11px] leading-[1.45] text-ink">
            {payload.stdout_tail}
          </pre>
        )}
        {payload.stderr_tail && (
          <pre className="m-0 max-h-28 overflow-auto rounded-[var(--r-xs)] bg-red-tint/60 p-2 font-mono text-[11px] leading-[1.45] text-red-ink">
            {payload.stderr_tail}
          </pre>
        )}
      </div>
    )
  }

  if (payload.kind === 'mcp') {
    return (
      <div className="flex flex-col gap-1.5" data-tool-payload="mcp">
        <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11.5px]">
          <Badge variant="neutral">{payload.server}</Badge>
          <span className="font-medium text-ink">{payload.tool}</span>
        </div>
        {payload.input_summary && (
          <div className="rounded-[var(--r-xs)] bg-page px-2 py-1 font-mono text-[11px] text-ink-2">
            <span className="text-ink-3">{t('toolCard.mcpInput')}: </span>
            {payload.input_summary}
          </div>
        )}
        {payload.output_summary && (
          <div className="rounded-[var(--r-xs)] bg-page px-2 py-1 font-mono text-[11px] text-ink">
            <span className="text-ink-3">{t('toolCard.mcpOutput')}: </span>
            {payload.output_summary}
          </div>
        )}
      </div>
    )
  }

  // Inline Harness Tool Approval Card (STRICTLY ZERO context menus on approval buttons!)
  const busy = resolvingApprovalId === payload.approval_id || clickedResolution !== null
  const settled = payload.resolution != null

  const triggerApproval = async (resolution: ToolApprovalResolution) => {
    if (!sessionId || !onResolveApproval || settled || busy) return
    setClickedResolution(resolution)
    try {
      await onResolveApproval({
        sessionId,
        approvalId: payload.approval_id,
        resolution,
        requiresHostReceipt: payload.requires_host_approval_receipt,
      })
    } finally {
      setClickedResolution(null)
    }
  }

  const waitingLabel =
    clickedResolution === 'approved_session' ||
    (clickedResolution === 'approved_once' && payload.requires_host_approval_receipt)
      ? t('shell.waitingSystemConfirm')
      : null

  const cleanedSingleTarget = cleanAffectedTargetSummary(payload.target)
  const { paths: parsedApprovalPaths, trailingMoreCount } = parseApprovalBatchPaths(
    payload.tool_name,
    cleanedSingleTarget || payload.target,
  )
  const isBatchPathList = parsedApprovalPaths.length > 1 || trailingMoreCount > 0
  const hasHiddenPaths = parsedApprovalPaths.length > MAX_VISIBLE_APPROVAL_PATHS
  const visibleApprovalPaths =
    showAllPaths || !hasHiddenPaths
      ? parsedApprovalPaths
      : parsedApprovalPaths.slice(0, MAX_VISIBLE_APPROVAL_PATHS)
  const hiddenPathCount = Math.max(0, parsedApprovalPaths.length - MAX_VISIBLE_APPROVAL_PATHS)

  return (
    <div
      className="flex flex-col gap-2"
      data-tool-payload="approval"
      data-approval-id={payload.approval_id}
      onContextMenu={(e) => e.preventDefault()}
    >
      {!isBatchPathList && (cleanedSingleTarget || payload.target) && (
        <div className="flex flex-wrap items-center gap-2 text-[12px]">
          <span
            data-approval-single-target
            className="break-all font-mono text-[11.5px] text-ink"
          >
            {cleanedSingleTarget || payload.target}
          </span>
        </div>
      )}

      {isBatchPathList && (
        <div
          data-approval-target-paths
          className="flex flex-col gap-1 rounded-[var(--r-xs)] bg-page px-2.5 py-1.5 ring-1 ring-line-soft"
        >
          <ul className="m-0 flex list-none flex-col gap-0.5 p-0">
            {visibleApprovalPaths.map((relPath, idx) => (
              <li
                key={`${relPath}-${idx}`}
                data-approval-target-path
                className="break-all font-mono text-[11px] leading-[1.45] text-ink-2"
              >
                {relPath}
              </li>
            ))}
          </ul>
          {(hasHiddenPaths || trailingMoreCount > 0) && (
            <div className="mt-0.5 flex flex-wrap items-center gap-2">
              {hasHiddenPaths && (
                <button
                  type="button"
                  data-approval-paths-toggle
                  aria-expanded={showAllPaths}
                  onClick={() => setShowAllPaths((v) => !v)}
                  className="hx-focus w-fit cursor-pointer rounded text-[11px] font-medium text-accent-ink hover:underline"
                >
                  {showAllPaths
                    ? t('toolCard.showFewerPaths')
                    : t('toolCard.showAllPaths', { count: hiddenPathCount })}
                </button>
              )}
              {trailingMoreCount > 0 && (
                <span data-approval-paths-more className="font-mono text-[10.5px] text-ink-3">
                  {t('toolCard.morePathsCount', { count: trailingMoreCount })}
                </span>
              )}
            </div>
          )}
        </div>
      )}

      <details
        data-slot="tool-technical-details"
        className="rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink-3 ring-1 ring-line-soft"
      >
        <summary className="cursor-pointer select-none text-[11px] font-medium text-ink-2">
          {t('common.technicalDetails')}
        </summary>
        <div className="mt-1.5 flex flex-col gap-1.5">
          <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-ink-2">
            <span>{payload.tool_name}</span>
            <Badge variant="line">{payload.tier.toUpperCase()}</Badge>
            {payload.requires_host_approval_receipt && (
              <Badge variant="line" data-approval-native-required>
                <Icon name="shield" size={11} />
                {t('needsYou.nativeAttestedBadge')}
              </Badge>
            )}
          </div>
          <div className="break-all font-mono text-[10.5px] text-ink-3">{callId}</div>
          {payload.target !== cleanedSingleTarget && (
            <div className="break-all font-mono text-[10.5px] text-ink-3">{payload.target}</div>
          )}
          <GuardianReviewMeta
            source={payload.guardian_source}
            verdict={payload.guardian_verdict}
            riskNote={payload.guardian_risk_note}
          />
        </div>
      </details>

      {settled ? (
        <div className="flex flex-col gap-1.5">
          <span
            data-approval-resolution={approvalClosedWithTurn ? 'closed_with_turn' : payload.resolution}
            className="inline-flex h-[22px] w-fit items-center gap-1.5 rounded-full bg-surface px-2 text-[11.5px] font-medium text-ink-2 ring-1 ring-line-soft"
          >
            <span
              className={`size-1.5 rounded-full ${
                approvalClosedWithTurn || payload.resolution === 'rejected' ? 'bg-ink-3' : 'bg-green'
              }`}
              aria-hidden="true"
            />
            {approvalClosedWithTurn
              ? t('toolCard.approvalClosedWithTurn')
              : payload.resolution === 'approved_once'
                ? t('toolCard.approvedOnce')
                : payload.resolution === 'approved_session'
                  ? t('toolCard.approvedSession')
                  : t('toolCard.rejected')}
          </span>
          {approvalClosedWithTurn && (
            <p data-approval-closed-note className="m-0 text-[11.5px] leading-relaxed text-ink-3">
              {t('toolCard.approvalClosedWithTurnHint')}
            </p>
          )}
          {executionFailureDetail && (
            <div
              role="alert"
              data-approval-execution-failed
              className="rounded-[var(--r-xs)] border-l-2 border-l-[var(--red)] bg-red-tint/50 px-2.5 py-1.5 text-[11.5px] leading-relaxed text-red-ink"
            >
              {executionFailureDetail}
            </div>
          )}
        </div>
      ) : (
        <div
          className="flex flex-wrap items-center justify-end gap-1.5"
          data-slot="inline-tool-approval-actions"
          onContextMenu={(e) => e.preventDefault()}
        >
          <Button
            ref={rejectBtnRef}
            size="xs"
            variant="ghost"
            loading={clickedResolution === 'rejected'}
            disabled={busy || !sessionId}
            data-tool-approve-reject={payload.approval_id}
            onClick={() => void triggerApproval('rejected')}
          >
            {t('toolCard.rejectBtn')}
          </Button>
          <Button
            size="xs"
            variant="default"
            loading={clickedResolution === 'approved_once' || (resolvingApprovalId === payload.approval_id && !clickedResolution)}
            disabled={busy || !sessionId}
            data-tool-approve-once={payload.approval_id}
            onClick={() => void triggerApproval('approved_once')}
          >
            {clickedResolution === 'approved_once' && waitingLabel ? waitingLabel : t('toolCard.approveOnceBtn')}
          </Button>
          <Button
            size="xs"
            variant="primary"
            loading={clickedResolution === 'approved_session'}
            disabled={busy || !sessionId}
            data-tool-approve-session={payload.approval_id}
            onClick={() => void triggerApproval('approved_session')}
          >
            <Icon name="shield" size={11} />
            {clickedResolution === 'approved_session' && waitingLabel ? waitingLabel : t('toolCard.approveSessionBtn')}
          </Button>
        </div>
      )}
    </div>
  )
}
