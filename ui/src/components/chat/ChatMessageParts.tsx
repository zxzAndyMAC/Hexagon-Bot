// Extracted Chat Message Sub-Parts: AttachmentCard, StagedAssetCard, SwitchoverBanner, ToolReceiptList, MessageActionBar (D40).
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { GitBranch, Pencil } from 'lucide-react'
import type {
  MessageAttachment,
  SessionId,
  SessionPermissionMode,
  SwitchoverReason,
  SwitchoverTraceEvent,
  ToolApprovalResolution,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { toastOk } from '@/toast'
import { formatBytes } from '@/lib/formatBytes'
import { Icon } from '@/components/Icon'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { IconButton } from '@/components/ui/icon-button'
import { ReadExplorationGroup } from './ReadExplorationGroup'
import { RichToolReceiptCard } from './RichToolReceiptCard'

function switchoverReasonKey(reason: SwitchoverReason, handoffUsed: boolean): string {
  switch (reason) {
    case 'quota_exhausted':
      return handoffUsed ? 'chat.switchoverQuotaExhausted' : 'chat.switchoverDirectQuotaExhausted'
    case 'rate_limited':
      return handoffUsed ? 'chat.switchoverRateLimited' : 'chat.switchoverDirectRateLimited'
    case 'auth_expired':
      return handoffUsed ? 'chat.switchoverAuthExpired' : 'chat.switchoverDirectAuthExpired'
    case 'backend_unavailable':
      return handoffUsed ? 'chat.switchoverBackendUnavailable' : 'chat.switchoverDirectBackendUnavailable'
    case 'context_overflow':
      return handoffUsed ? 'chat.switchoverContextOverflow' : 'chat.switchoverDirectContextOverflow'
    case 'manual_switch':
      return handoffUsed ? 'chat.switchoverManualSwitch' : 'chat.switchoverDirectManualSwitch'
    case 'primary_recovered':
      return handoffUsed ? 'chat.switchoverPrimaryRecovered' : 'chat.switchoverDirectPrimaryRecovered'
  }
}

export function ToolReceiptList({
  receipts,
  turnId,
  sessionId,
  effectivePermissionMode,
  workspaceBound,
  forcedExpandedCalls,
  highlightedCallId,
  resolvingApprovalId,
  onOpenFile,
  onResolveApproval,
}: {
  receipts: ToolReceiptSummary[]
  turnId: string
  sessionId: SessionId | null
  effectivePermissionMode?: SessionPermissionMode | null
  workspaceBound?: boolean
  forcedExpandedCalls: Record<string, boolean>
  highlightedCallId: string | null
  resolvingApprovalId: string | null
  onOpenFile?: (path: string, line?: number) => void
  onResolveApproval?: (args: {
    sessionId: SessionId
    approvalId: string
    resolution: ToolApprovalResolution
    requiresHostReceipt: boolean
  }) => Promise<unknown>
}) {
  if (receipts.length === 0) return null

  const segments: Array<
    | { kind: 'read_group'; key: string; items: ToolReceiptSummary[] }
    | { kind: 'rich'; key: string; item: ToolReceiptSummary }
  > = []

  for (const r of receipts) {
    const isReadChip = r.tier === 'read_chip' && !r.payload
    if (isReadChip) {
      const last = segments[segments.length - 1]
      if (last && last.kind === 'read_group') last.items.push(r)
      else segments.push({ kind: 'read_group', key: `rg-${r.call_id}`, items: [r] })
    } else {
      segments.push({ kind: 'rich', key: r.call_id, item: r })
    }
  }

  return (
    <div className="my-2 flex flex-col gap-1.5" data-slot="tool-receipts">
      {segments.map((seg) =>
        seg.kind === 'read_group' ? (
          <ReadExplorationGroup key={seg.key} receipts={seg.items} onOpenFile={onOpenFile} />
        ) : (
          <RichToolReceiptCard
            key={seg.key}
            receipt={seg.item}
            turnId={turnId}
            sessionId={sessionId}
            effectivePermissionMode={effectivePermissionMode}
            workspaceBound={workspaceBound}
            forcedExpanded={Boolean(forcedExpandedCalls[seg.item.call_id])}
            highlighted={highlightedCallId === seg.item.call_id}
            resolvingApprovalId={resolvingApprovalId}
            onOpenFile={onOpenFile}
            onResolveApproval={onResolveApproval}
          />
        ),
      )}
    </div>
  )
}

export function SwitchoverBanner({
  trace,
  botLabel,
  targetBackendLabel,
}: {
  trace: SwitchoverTraceEvent
  botLabel: string
  targetBackendLabel: string
}) {
  const { t } = useTranslation()
  const message = t(switchoverReasonKey(trace.reason, trace.handoff_used), {
    bot: botLabel,
    backend: targetBackendLabel,
  })
  return (
    <div
      data-slot="switchover-trace"
      data-switchover-reason={trace.reason}
      className="hx-enter-subtle my-2 flex flex-wrap items-center gap-2 rounded-[var(--r-card)] border-l-2 border-l-[var(--line-strong)] bg-inset px-3 py-2 text-[12px] text-ink ring-1 ring-line-soft"
    >
      <Icon name="bolt" size={14} className="shrink-0 text-ink-3" />
      <span className="font-medium text-ink">{t('chat.switchoverLabel')}</span>
      <span className="text-ink-2" data-switchover-message>
        {message}
      </span>
    </div>
  )
}

function StagedAssetCard({
  attachment,
  onRemove,
}: {
  attachment: Extract<MessageAttachment, { kind: 'staged_asset' }>
  onRemove?: () => void
}) {
  const { t } = useTranslation()
  const previewHash = attachment.preview_hash ?? null
  const previewUrl = useAppStore((s) => (previewHash ? s.previewBlobUrlsByHash[previewHash] : undefined))
  const loadAttachmentPreviewUrl = useAppStore((s) => s.loadAttachmentPreviewUrl)

  useEffect(() => {
    if (attachment.asset_kind === 'image' && previewHash && !previewUrl) {
      void loadAttachmentPreviewUrl(previewHash)
    }
  }, [attachment.asset_kind, previewHash, previewUrl, loadAttachmentPreviewUrl])

  const detailParts: string[] = []
  if (attachment.asset_kind === 'folder' && attachment.folder_file_count != null) {
    detailParts.push(
      `${attachment.folder_file_count}${attachment.folder_truncated ? '+' : ''} ${t('attachments.filesUnit')}`,
    )
  } else if (attachment.asset_kind === 'image' && attachment.width != null && attachment.height != null) {
    detailParts.push(`${attachment.width}×${attachment.height}`)
  }
  detailParts.push(formatBytes(attachment.byte_len))
  if (attachment.asset_kind === 'folder' && attachment.folder_truncated) {
    detailParts.push(t('attachments.truncatedLabel'))
  }

  return (
    <span
      data-slot="staged-asset-card"
      data-asset-kind={attachment.asset_kind}
      data-attachment-id={attachment.attachment_id}
      className="inline-flex items-center gap-1.5 rounded-[var(--r-sm)] bg-inset px-2 py-1 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line)]"
    >
      {attachment.asset_kind === 'image' && previewUrl ? (
        <img
          src={previewUrl}
          alt={attachment.display_name}
          className="size-7 shrink-0 rounded-[4px] object-cover ring-1 ring-line-soft"
        />
      ) : attachment.asset_kind === 'folder' ? (
        <Icon name="folder" size={13} className="shrink-0 text-ink-3" />
      ) : attachment.asset_kind === 'image' ? (
        <Icon name="image" size={13} className="shrink-0 text-ink-3" />
      ) : (
        <FileTypeIcon name={attachment.display_name} kind="file" size={13} />
      )}
      <span className="max-w-[220px] truncate font-mono text-[11.5px]">
        {attachment.asset_kind === 'folder' ? `${attachment.display_name}/` : attachment.display_name}
      </span>
      <span className="shrink-0 font-mono text-[10.5px] text-ink-3 tabular-nums">
        {detailParts.join(' · ')}
      </span>
      {onRemove && (
        <button
          type="button"
          aria-label={t('chat.removeAttachment')}
          onClick={onRemove}
          className="hx-focus cursor-pointer rounded-[var(--r-xs)] text-ink-3 hover:text-ink"
        >
          <Icon name="close" size={12} />
        </button>
      )}
    </span>
  )
}

export function AttachmentCard({
  attachment,
  onRemove,
  onOpenFile,
}: {
  attachment: MessageAttachment
  onRemove?: () => void
  onOpenFile?: (path: string) => void
}) {
  const { t } = useTranslation()
  if (attachment.kind === 'file_ref') {
    return (
      <span className="inline-flex items-center gap-1.5 rounded-[var(--r-sm)] bg-inset px-2 py-1 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line)]">
        <FileTypeIcon name={attachment.display_path} kind="file" size={13} />
        {onOpenFile ? (
          <button
            type="button"
            onClick={() => onOpenFile(attachment.display_path)}
            className="hx-focus cursor-pointer font-mono text-[11.5px] hover:underline"
          >
            {attachment.display_path}
          </button>
        ) : (
          <span className="font-mono text-[11.5px]">{attachment.display_path}</span>
        )}
        {onRemove && (
          <button
            type="button"
            aria-label={t('chat.removeAttachment')}
            onClick={onRemove}
            className="hx-focus cursor-pointer rounded-[var(--r-xs)] text-ink-3 hover:text-ink"
          >
            <Icon name="close" size={12} />
          </button>
        )}
      </span>
    )
  }
  if (attachment.kind === 'staged_asset') {
    return <StagedAssetCard attachment={attachment} onRemove={onRemove} />
  }
  const ann = attachment.annotation
  return (
    <div
      data-slot="untrusted-element-card"
      data-trust={ann.trust}
      className="flex flex-col gap-1 rounded-[var(--r-card)] border-l-2 border-l-[var(--orange)] bg-inset px-3 py-2 text-[12px] text-ink ring-1 ring-line-soft"
    >
      <div className="flex items-center gap-2">
        <span className="inline-flex items-center gap-1 rounded-full bg-surface px-2 py-0.5 text-[11px] font-medium text-ink-2 ring-1 ring-line-soft">
          <span className="size-1.5 rounded-full bg-orange" aria-hidden="true" />
          {t('chat.untrustedBadge')}
        </span>
        <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-ink-2">{ann.css_selector}</span>
        {onRemove && (
          <button
            type="button"
            aria-label={t('chat.removeAttachment')}
            onClick={onRemove}
            className="hx-focus cursor-pointer rounded-[var(--r-xs)] text-ink-3 hover:text-ink"
          >
            <Icon name="close" size={12} />
          </button>
        )}
      </div>
      <div className="text-[11.5px] text-ink-2">{ann.user_note}</div>
      <div className="flex items-center justify-between gap-2 text-[11px] text-ink-3">
        <span className="truncate font-mono">{ann.url}</span>
        <span>{t('chat.untrustedNotice')}</span>
      </div>
    </div>
  )
}

export function MessageActionBar({
  text,
  timestampLabel,
  onRetry,
  onReply,
  onEdit,
  onFork,
  retryDisabled,
  editDisabled,
  forkDisabled,
}: {
  text: string
  timestampLabel?: string
  onRetry?: () => void
  onReply?: () => void
  onEdit?: () => void
  onFork?: () => void
  retryDisabled?: boolean
  editDisabled?: boolean
  forkDisabled?: boolean
}) {
  const { t } = useTranslation()
  const [copied, setCopied] = useState(false)
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(
    () => () => {
      if (timerRef.current) clearTimeout(timerRef.current)
    },
    [],
  )

  const handleCopy = () => {
    void navigator.clipboard?.writeText(text).catch(() => {})
    setCopied(true)
    toastOk(t('common.copied'))
    if (timerRef.current) clearTimeout(timerRef.current)
    timerRef.current = setTimeout(() => setCopied(false), 1800)
  }

  return (
    <div data-slot="message-actions" className="flex items-center justify-end gap-0.5 pt-0.5 text-ink-3">
      <div className="flex items-center gap-0.5 opacity-70 transition-opacity duration-150 group-hover/msg:opacity-100 group-focus-within/msg:opacity-100">
        {onReply && (
          <IconButton label={t('chat.quickReply')} size="sm" data-msg-reply onClick={onReply}>
            <Icon name="undo" size={12} />
          </IconButton>
        )}
        <IconButton label={copied ? t('common.copied') : t('chat.copyMessage')} size="sm" data-msg-copy onClick={handleCopy}>
          <Icon name={copied ? 'check' : 'copy'} size={12} />
        </IconButton>
        {onEdit && (
          <IconButton
            label={t('chat.editAndRegenerate')}
            size="sm"
            disabled={editDisabled}
            data-msg-edit-regen
            onClick={onEdit}
          >
            <Pencil className="size-3" />
          </IconButton>
        )}
        {onFork && (
          <IconButton
            label={t('chat.forkFromHere')}
            size="sm"
            disabled={forkDisabled}
            data-msg-fork
            onClick={onFork}
          >
            <GitBranch className="size-3" />
          </IconButton>
        )}
        {onRetry && (
          <IconButton label={t('chat.retryMessage')} size="sm" disabled={retryDisabled} data-msg-retry onClick={onRetry}>
            <Icon name="refresh" size={12} />
          </IconButton>
        )}
      </div>
      {timestampLabel && (
        <span className="ml-1 font-mono text-[10.5px] text-ink-3 tabular-nums" data-msg-timestamp>
          {timestampLabel}
        </span>
      )}
    </div>
  )
}
