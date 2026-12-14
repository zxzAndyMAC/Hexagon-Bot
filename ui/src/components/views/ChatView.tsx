// View 1: Instant Chat / Workspace (interaction.md §3.1).
// Zero-popup cold start, 3 starter chips, drag-and-drop folder binding, floating composer
// with Bot/Group + WorkspaceScope + Engine capsules, #/@/+ popovers, UntrustedWebContent cards,
// 3-tier streaming timeline, inline Fallback switchover trace, and structured InlineError recovery.
import { useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import type {
  BotId,
  MessageAttachment,
  MidTurnSwitchPolicy,
  ProtocolError,
  ReasoningFold,
  SwitchoverTraceEvent,
  TimelineEntry,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { collectTrustedWorkspaces, makeDemoWorkspaceFromPath } from '@/lib/workspaceScope'
import { isComposingEvent } from '@/keymap'
import { iconKeyForBackend } from '@/providerIcons'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { CodeChip } from '@/components/ui/code-chip'
import { Avatar } from '@/components/ui/avatar'
import { Input } from '@/components/ui/input'
import { PixelGrid, Shimmer } from '@/components/ui/spinner'
import { InlineError } from '@/components/ui/inline-error'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'

const DEMO_PATHS = [
  'packages/protocol-ts/src/bindings.ts',
  'packages/protocol-ts/src/index.ts',
  'ui/src/transport/tauriTransport.ts',
  'ui/src/store.ts',
  'ui/src/keymap.ts',
]

function ReasoningBlock({
  summary,
  durationMs,
  tokPerSec,
  live,
}: {
  summary: string
  durationMs: number
  tokPerSec?: number | null
  live?: boolean
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(Boolean(live))
  const sec = (durationMs / 1000).toFixed(1)

  return (
    <div className="thinking-row" data-slot="reasoning-fold">
      <button
        type="button"
        className="thinking-toggle hx-focus rounded-[var(--r-xs)]"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        {live ? <PixelGrid /> : <Icon name="reasoning" size={13} className="text-ink-3" />}
        <span>{live ? <Shimmer>{t('chat.reasoningLive')}</Shimmer> : t('chat.reasoningTitle')}</span>
        <span className="font-mono text-[11.5px] text-ink-3 tabular-nums">{sec}s</span>
        {tokPerSec != null && (
          <span className="font-mono text-[11.5px] text-ink-3 tabular-nums">
            · {tokPerSec.toFixed(1)} tok/s
          </span>
        )}
        <Icon name={open ? 'chevron-up' : 'chevron-down'} size={12} className="text-ink-3" />
      </button>
      {open && (
        <div className="thinking-full text-[12px]" data-reasoning-body>
          {summary}
        </div>
      )}
    </div>
  )
}

function ToolReceiptList({ receipts }: { receipts: ToolReceiptSummary[] }) {
  const { t } = useTranslation()
  const [expanded, setExpanded] = useState<Record<string, boolean>>({})
  if (receipts.length === 0) return null

  const readChips = receipts.filter((r) => r.tier === 'read_chip')
  const writeCards = receipts.filter((r) => r.tier === 'write_or_command_card')

  return (
    <div className="my-2 flex flex-col gap-1.5" data-slot="tool-receipts">
      {readChips.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5" data-tier="read_chip">
          {readChips.map((r) => (
            <CodeChip key={r.call_id} file={Boolean(r.affected_target)}>
              {`${r.tool_name} · ${r.summary}`}
            </CodeChip>
          ))}
        </div>
      )}

      {writeCards.map((r) => {
        const isOpen = Boolean(expanded[r.call_id]) || r.status === 'outcome_unknown'
        const statusVariant =
          r.status === 'committed'
            ? 'ok'
            : r.status === 'failed'
              ? 'err'
              : r.status === 'outcome_unknown'
                ? 'warn'
                : 'neutral'
        const statusText =
          r.status === 'committed'
            ? t('chat.toolStatusCommitted')
            : r.status === 'failed'
              ? t('chat.toolStatusFailed')
              : r.status === 'outcome_unknown'
                ? t('chat.toolStatusUnknown')
                : t('chat.toolStatusRunning')

        return (
          <div
            key={r.call_id}
            data-tier="write_or_command_card"
            data-tool-status={r.status}
            className="rounded-[var(--r-card)] bg-surface shadow-[var(--shadow-card)]"
          >
            <button
              type="button"
              aria-expanded={isOpen}
              onClick={() => setExpanded((prev) => ({ ...prev, [r.call_id]: !prev[r.call_id] }))}
              className="hx-focus flex w-full cursor-pointer items-center gap-2 rounded-[var(--r-card)] px-3 py-2 text-left text-[12.5px]"
            >
              <Icon name="terminal" size={13} className="text-ink-2" />
              <span className="font-mono text-[12px] font-medium text-ink">{r.tool_name}</span>
              <span className="min-w-0 flex-1 truncate text-ink-2">{r.summary}</span>
              <Badge variant={statusVariant} loading={r.status === 'running'}>
                {statusText}
              </Badge>
              <Icon name={isOpen ? 'chevron-up' : 'chevron-down'} size={13} className="text-ink-3" />
            </button>
            {isOpen && (
              <div className="border-t border-line-soft bg-inset px-3 py-2 text-[12px] text-ink-2">
                {r.affected_target && (
                  <div className="mb-1 flex items-center gap-1.5 font-mono text-[11.5px]">
                    <FileTypeIcon name={r.affected_target} kind="file" size={13} />
                    <span>{r.affected_target}</span>
                  </div>
                )}
                <div className="font-mono text-[11.5px]">{r.summary}</div>
                {r.status === 'outcome_unknown' && (
                  <div
                    role="alert"
                    className="mt-2 flex items-start gap-2 rounded-[var(--r-sm)] bg-orange-tint px-2.5 py-2 text-[12px] text-orange-ink"
                  >
                    <Icon name="warn" size={14} className="mt-0.5 shrink-0 text-orange" />
                    <span>{t('chat.toolOutcomeUnknownHint')}</span>
                  </div>
                )}
              </div>
            )}
          </div>
        )
      })}
    </div>
  )
}

function SwitchoverBanner({ trace }: { trace: SwitchoverTraceEvent }) {
  const { t } = useTranslation()
  return (
    <div
      data-slot="switchover-trace"
      className="my-2 flex flex-wrap items-center gap-2 rounded-[var(--r-card)] bg-accent-tint px-3 py-2 text-[12px] text-ink"
    >
      <Icon name="bolt" size={14} className="text-accent-ink" />
      <span className="font-medium text-accent-ink">{t('chat.switchoverLabel')}</span>
      <span className="text-ink-2">{trace.summary}</span>
      {trace.handoff_used && <Badge variant="info">{t('chat.switchoverHandoff')}</Badge>}
    </div>
  )
}

function AttachmentCard({
  attachment,
  onRemove,
}: {
  attachment: MessageAttachment
  onRemove?: () => void
}) {
  const { t } = useTranslation()
  if (attachment.kind === 'file_ref') {
    return (
      <span className="inline-flex items-center gap-1.5 rounded-[var(--r-sm)] bg-inset px-2 py-1 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line)]">
        <FileTypeIcon name={attachment.display_path} kind="file" size={13} />
        <span className="font-mono text-[11.5px]">{attachment.display_path}</span>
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
  const ann = attachment.annotation
  return (
    <div
      data-slot="untrusted-element-card"
      data-trust={ann.trust}
      className="flex flex-col gap-1 rounded-[var(--r-card)] bg-orange-tint px-3 py-2 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line)]"
    >
      <div className="flex items-center gap-2">
        <Badge variant="warn">{t('chat.untrustedBadge')}</Badge>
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

export function ChatView() {
  const { t } = useTranslation()
  const clientMode = useAppStore((s) => s.client.mode)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const boundWorkspacesLoaded = useAppStore((s) => s.boundWorkspacesLoaded)
  const pickingWorkspace = useAppStore((s) => s.pickingWorkspace)
  const unbindingWorkspaceId = useAppStore((s) => s.unbindingWorkspaceId)
  const sessions = useAppStore((s) => s.sessions)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const snapshots = useAppStore((s) => s.snapshots)
  const liveTurns = useAppStore((s) => s.liveTurns)
  const sessionErrors = useAppStore((s) => s.sessionErrors)
  const draftsBySession = useAppStore((s) => s.draftsBySession)
  const attachmentsBySession = useAppStore((s) => s.attachmentsBySession)
  const overrideBackendBySession = useAppStore((s) => s.overrideBackendBySession)
  const bots = useAppStore((s) => s.bots)
  const groups = useAppStore((s) => s.groups)
  const backends = useAppStore((s) => s.backends)

  const setSessionDraft = useAppStore((s) => s.setSessionDraft)
  const addAttachment = useAppStore((s) => s.addAttachment)
  const removeAttachment = useAppStore((s) => s.removeAttachment)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const unbindWorkspace = useAppStore((s) => s.unbindWorkspace)
  const bindWorkspace = useAppStore((s) => s.bindWorkspace)
  const detachWorkspace = useAppStore((s) => s.detachWorkspace)
  const sendMessage = useAppStore((s) => s.sendMessage)
  const cancelActiveTurn = useAppStore((s) => s.cancelActiveTurn)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const switchTurnBackend = useAppStore((s) => s.switchTurnBackend)
  const setSessionBackendOverride = useAppStore((s) => s.setSessionBackendOverride)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const setSidecarOpen = useAppStore((s) => s.setSidecarOpen)
  const setBrowserAnnotateMode = useAppStore((s) => s.setBrowserAnnotateMode)

  const [dragOver, setDragOver] = useState(false)
  const [workspacePopoverOpen, setWorkspacePopoverOpen] = useState(false)
  const [workspaceInput, setWorkspaceInput] = useState('')
  const [targetPopoverOpen, setTargetPopoverOpen] = useState(false)
  const [backendPopoverOpen, setBackendPopoverOpen] = useState(false)
  const [attachMenuOpen, setAttachMenuOpen] = useState(false)
  const [mentionQuery, setMentionQuery] = useState<string | null>(null)
  const [pathQuery, setPathQuery] = useState<string | null>(null)
  const [selectedMentions, setSelectedMentions] = useState<BotId[]>([])
  const textareaRef = useRef<HTMLTextAreaElement>(null)

  const snapshot = activeSessionId ? snapshots[activeSessionId] : undefined
  const liveTurn = activeSessionId ? liveTurns[activeSessionId] : undefined
  const inlineError = activeSessionId ? sessionErrors[activeSessionId] : null
  const draft = activeSessionId ? draftsBySession[activeSessionId] ?? '' : ''
  const attachments = activeSessionId ? attachmentsBySession[activeSessionId] ?? [] : []
  const backendOverride = activeSessionId ? overrideBackendBySession[activeSessionId] : null

  const entries: TimelineEntry[] = snapshot?.entries ?? []
  const workspace = snapshot?.summary.workspace ?? { kind: 'unbound' }
  const target = snapshot?.summary.target
  const isTauriMode = clientMode === 'tauri'
  const trustedWorkspaces = useMemo(
    () =>
      boundWorkspacesLoaded
        ? boundWorkspaces
        : collectTrustedWorkspaces(sessions, snapshots, boundWorkspaces),
    [boundWorkspacesLoaded, boundWorkspaces, sessions, snapshots],
  )

  const targetName = useMemo(() => {
    if (!target) return bots[0]?.display_name ?? 'Bot'
    if (target.kind === 'direct_bot') {
      return bots.find((b) => b.bot_id === target.bot_id)?.display_name ?? target.bot_id
    }
    return groups.find((g) => g.group_id === target.group_id)?.display_name ?? target.group_id
  }, [target, bots, groups])

  const activeBackend = useMemo(() => {
    const id = liveTurn?.backend_id ?? backendOverride?.backend_id ?? backends.find((b) => b.ui_status.primary === 'ready')?.backend_id ?? backends[0]?.backend_id
    return backends.find((b) => b.backend_id === id) ?? null
  }, [liveTurn, backendOverride, backends])

  const activeModel = liveTurn?.model_id ?? backendOverride?.model_id ?? activeBackend?.available_models[0] ?? 'default'

  const botName = (id: BotId) => bots.find((b) => b.bot_id === id)?.display_name ?? id

  const handleDraftChange = (val: string) => {
    if (!activeSessionId) return
    setSessionDraft(activeSessionId, val)
    const atMatch = /(?:^|\s)@([^\s]*)$/.exec(val)
    const hashMatch = /(?:^|\s)#([^\s]*)$/.exec(val)
    setMentionQuery(atMatch ? atMatch[1].toLowerCase() : null)
    setPathQuery(hashMatch ? hashMatch[1].toLowerCase() : null)
  }

  const insertMention = (botId: BotId, name: string) => {
    if (!activeSessionId) return
    const replaced = draft.replace(/@[^\s]*$/, `@${name} `)
    setSessionDraft(activeSessionId, replaced === draft ? `${draft}@${name} ` : replaced)
    setSelectedMentions((prev) => (prev.includes(botId) ? prev : [...prev, botId]))
    setMentionQuery(null)
    textareaRef.current?.focus()
  }

  const insertPathRef = (path: string) => {
    if (!activeSessionId) return
    const replaced = draft.replace(/#[^\s]*$/, `#${path} `)
    setSessionDraft(activeSessionId, replaced === draft ? `${draft}#${path} ` : replaced)
    addAttachment(activeSessionId, { kind: 'file_ref', display_path: path, mime_type: null, byte_len: 0 })
    setPathQuery(null)
    textareaRef.current?.focus()
  }

  const handleSend = async (explicitText?: string) => {
    if (!activeSessionId) return
    const mentions = [...selectedMentions]
    setSelectedMentions([])
    setMentionQuery(null)
    setPathQuery(null)
    await sendMessage(activeSessionId, explicitText, mentions)
  }

  const handleDropFolder = async (e: React.DragEvent) => {
    e.preventDefault()
    setDragOver(false)
    if (!activeSessionId) return
    // Trust boundary (D04 / W1-02): in real Tauri desktop mode, OS folder drops are handled
    // exclusively by the desktop host (`hex://workspace-bound`). Renderer DOM drop MUST NEVER
    // derive local path hashes or dispatch bind_workspace / bind_workspace_path.
    if (isTauriMode) {
      return
    }
    const droppedText =
      e.dataTransfer.getData('text/uri-list') ||
      e.dataTransfer.getData('text/plain') ||
      e.dataTransfer.files?.[0]?.name ||
      ''
    const normalized = droppedText.replace(/^file:\/\//, '').trim()
    if (!normalized) return
    await bindWorkspace(activeSessionId, makeDemoWorkspaceFromPath(normalized))
  }

  const renderRecoveryActions = (error: ProtocolError) => {
    const action = error.recovery_action
    switch (action.kind) {
      case 'open_engine_center':
        return (
          <Button size="xs" variant="primary" onClick={() => setActiveView('usage')}>
            <Icon name="gauge" size={12} />
            {t('chat.errorOpenEngineCenter')}
          </Button>
        )
      case 'switch_backend':
        return (
          <Button size="xs" variant="primary" onClick={() => setBackendPopoverOpen(true)}>
            <Icon name="bolt" size={12} />
            {t('chat.errorSwitchBackend')}
          </Button>
        )
      case 'reauthenticate':
        return (
          <Button size="xs" variant="primary" onClick={() => setActiveView('usage')}>
            <Icon name="key" size={12} />
            {t('chat.errorReauth')}
          </Button>
        )
      case 'request_os_permission':
        return (
          <Button size="xs" variant="primary" onClick={() => setActiveView('usage')}>
            <Icon name="shield" size={12} />
            {t('chat.errorRequestPermission')}
          </Button>
        )
      case 'inspect_unknown_side_effect':
        return (
          <Button size="xs" onClick={() => setActiveView('chat')}>
            <Icon name="warn" size={12} />
            {t('chat.errorInspectUnknown')}
          </Button>
        )
      default:
        return null
    }
  }

  const handleBackendSelect = async (backendId: string, modelId: string, policy: MidTurnSwitchPolicy) => {
    if (!activeSessionId) return
    setBackendPopoverOpen(false)
    if (liveTurn) {
      await switchTurnBackend(activeSessionId, liveTurn.bot_id, backendId, modelId, policy)
    } else {
      setSessionBackendOverride(activeSessionId, { backend_id: backendId, model_id: modelId })
    }
  }

  const filteredMentions = bots.filter((b) =>
    mentionQuery == null ? true : b.display_name.toLowerCase().includes(mentionQuery),
  )
  const filteredPaths = DEMO_PATHS.filter((p) =>
    pathQuery == null ? true : p.toLowerCase().includes(pathQuery),
  )

  const isColdStart = entries.length === 0 && !liveTurn
  const starters = [t('chat.starter1'), t('chat.starter2'), t('chat.starter3')]

  return (
    <div
      data-slot="chat-view"
      onDragOver={(e) => {
        e.preventDefault()
        setDragOver(true)
      }}
      onDragLeave={() => setDragOver(false)}
      onDrop={(e) => void handleDropFolder(e)}
      className="relative flex h-full flex-col overflow-hidden"
    >
      {/* Drag-and-drop workspace binding overlay */}
      {dragOver && (
        <div
          data-slot="workspace-drop-overlay"
          className="pointer-events-none absolute inset-3 z-20 flex flex-col items-center justify-center gap-2 rounded-[var(--r-panel)] border-2 border-dashed border-primary bg-accent-tint text-accent-ink"
        >
          <Icon name="folder" size={24} />
          <span className="text-[14px] font-medium">
            {t('chat.workspaceDropHint')}
          </span>
        </div>
      )}

      {/* Timeline / Cold-Start Scroll Region */}
      <div className="flex-1 overflow-y-auto px-6 pt-8 pb-6" style={{ scrollPaddingBottom: 180 }}>
        <div className="mx-auto flex w-full flex-col gap-4" style={{ maxWidth: 'var(--col-w)' }}>
          {isColdStart ? (
            <div data-slot="cold-start" className="my-12 flex flex-col items-center text-center">
              <span className="mb-4 grid size-10 place-items-center rounded-[12px] bg-ink text-page">
                <Icon name="hex" size={20} />
              </span>
              <h1 className="text-[22px] font-medium tracking-[-.02em] text-ink">
                {t('chat.greetingTitle')}
              </h1>
              <p className="mt-1.5 max-w-[440px] text-[13px] text-ink-2">
                {t('chat.greetingSubtitle')}
              </p>
              <div className="mt-6 flex flex-wrap justify-center gap-2" data-slot="starter-chips">
                {starters.map((chip, idx) => (
                  <Button
                    key={idx}
                    size="sm"
                    variant="default"
                    data-starter-chip={idx}
                    onClick={() => void handleSend(chip)}
                  >
                    <Icon name="sparkle" size={13} className="text-accent-ink" />
                    {chip}
                  </Button>
                ))}
              </div>
            </div>
          ) : (
            <>
              {entries.map((entry) => {
                const k = entry.kind
                if (k.kind === 'user_message') {
                  return (
                    <div key={entry.seq} data-entry-kind="user_message" className="flex flex-col items-end gap-1.5">
                      <div className="max-w-[82%] rounded-[18px] bg-[var(--bubble)] px-4 py-2.5 text-[14px] leading-[1.6] text-ink">
                        {k.text}
                      </div>
                      {k.attachments.length > 0 && (
                        <div className="flex max-w-[82%] flex-col gap-1.5">
                          {k.attachments.map((att, idx) => (
                            <AttachmentCard key={idx} attachment={att} />
                          ))}
                        </div>
                      )}
                    </div>
                  )
                }

                if (k.kind === 'switchover_notice') {
                  return (
                    <SwitchoverBanner
                      key={`sw-${k.trace.turn_id}-${k.trace.from_attempt_epoch}-${k.trace.to_attempt_epoch}`}
                      trace={k.trace}
                    />
                  )
                }

                if (k.kind === 'workspace_changed') {
                  const label =
                    k.current.kind === 'unbound'
                      ? t('chat.workspaceDetach')
                      : `${t('chat.workspaceBindApply')}: ${k.current.display_name}`
                  return (
                    <div key={entry.seq} className="sysrow justify-center text-[11.5px] text-ink-3">
                      <Icon name="folder" size={12} />
                      <span>{label}</span>
                    </div>
                  )
                }

                if (k.kind === 'system_notice') {
                  return (
                    <div
                      key={entry.seq}
                      role={k.severity === 'alert' ? 'alert' : 'status'}
                      className="rounded-[var(--r-card)] bg-inset px-3 py-2 text-[12.5px] text-ink-2"
                    >
                      {k.message}
                    </div>
                  )
                }

                // assistant_message
                const fold: ReasoningFold | null | undefined = k.reasoning_summary
                return (
                  <article key={entry.seq} data-entry-kind="assistant_message" className="flex gap-3">
                    <Avatar agentId={k.bot_id} name={botName(k.bot_id)} size={24} className="mt-0.5 shrink-0" />
                    <div className="min-w-0 flex-1">
                      <div className="mb-1 flex items-center gap-2 text-[12px]">
                        <span className="font-medium text-ink">{botName(k.bot_id)}</span>
                        <span className="font-mono text-[11px] text-ink-3">
                          {k.backend_id} · {k.model_id}
                        </span>
                      </div>
                      {fold && (
                        <ReasoningBlock
                          summary={fold.summary_text}
                          durationMs={fold.duration_ms}
                          tokPerSec={fold.tok_per_sec}
                        />
                      )}
                      <ToolReceiptList receipts={k.tool_receipts} />
                      <div className="msg-body max-w-none border-0 bg-transparent p-0 text-[14px] leading-[1.6] text-ink">
                        <ReactMarkdown remarkPlugins={[remarkGfm]}>{k.text}</ReactMarkdown>
                      </div>
                    </div>
                  </article>
                )
              })}

              {/* Live streaming turn */}
              {liveTurn && (
                <article
                  data-slot="live-turn"
                  data-turn-id={liveTurn.turn_id}
                  data-attempt-epoch={liveTurn.attempt_epoch}
                  className="flex gap-3"
                >
                  <Avatar agentId={liveTurn.bot_id} name={botName(liveTurn.bot_id)} size={24} className="mt-0.5 shrink-0" />
                  <div className="min-w-0 flex-1">
                    <div className="mb-1 flex items-center gap-2 text-[12px]">
                      <span className="font-medium text-ink">{botName(liveTurn.bot_id)}</span>
                      <span className="font-mono text-[11px] text-ink-3">
                        {liveTurn.backend_id} · {liveTurn.model_id}
                      </span>
                    </div>
                    {liveTurn.reasoning && (
                      <ReasoningBlock
                        summary={liveTurn.reasoning}
                        durationMs={liveTurn.reasoning_elapsed_ms}
                        tokPerSec={liveTurn.live_tok_per_sec}
                        live
                      />
                    )}
                    <ToolReceiptList receipts={liveTurn.tool_receipts} />
                    {liveTurn.text ? (
                      <div className="msg-body live max-w-none border-0 bg-transparent p-0 text-[14px] leading-[1.6] text-ink">
                        <ReactMarkdown remarkPlugins={[remarkGfm]}>{liveTurn.text}</ReactMarkdown>
                      </div>
                    ) : (
                      <div role="status" className="inline-flex items-center gap-2 text-[12.5px] text-ink-2">
                        <PixelGrid />
                        <Shimmer>{t('chat.reasoningLive')}</Shimmer>
                      </div>
                    )}
                  </div>
                </article>
              )}
            </>
          )}

          {inlineError && (
            <InlineError
              data-slot="session-inline-error"
              title={inlineError.error.message}
              code={inlineError.error.code}
              actions={renderRecoveryActions(inlineError.error)}
              onRetry={inlineError.error.retryable ? () => void handleSend() : undefined}
              retryLabel={inlineError.error.retryable ? t('common.retry') : undefined}
            />
          )}
        </div>
      </div>

      {/* Floating Composer */}
      <div className="shrink-0 px-6 pb-4">
        <div
          data-composer
          className="composer-box relative mx-auto flex w-full flex-col gap-2 rounded-[18px] bg-surface p-3 shadow-[var(--shadow-raised)]"
          style={{ maxWidth: 'var(--col-w)' }}
        >
          {/* @ mention popover */}
          {mentionQuery !== null && (
            <div
              role="listbox"
              aria-label={t('chat.attachMention')}
              className="absolute bottom-full left-3 z-20 mb-2 w-64 rounded-[12px] bg-surface p-1.5 shadow-[var(--shadow-overlay)]"
            >
              {filteredMentions.length === 0 ? (
                <div className="px-2.5 py-2 text-[12px] text-ink-3">{t('chat.mentionEmpty')}</div>
              ) : (
                filteredMentions.map((b) => (
                  <button
                    key={b.bot_id}
                    type="button"
                    onClick={() => insertMention(b.bot_id, b.display_name)}
                    className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[13px] hover:bg-hover"
                  >
                    <Avatar agentId={b.bot_id} name={b.display_name} size={18} />
                    <span>@{b.display_name}</span>
                  </button>
                ))
              )}
            </div>
          )}

          {/* # path popover */}
          {pathQuery !== null && (
            <div
              role="listbox"
              aria-label={t('chat.attachPath')}
              className="absolute bottom-full left-3 z-20 mb-2 w-80 rounded-[12px] bg-surface p-1.5 shadow-[var(--shadow-overlay)]"
            >
              {filteredPaths.length === 0 ? (
                <div className="px-2.5 py-2 text-[12px] text-ink-3">{t('chat.pathEmpty')}</div>
              ) : (
                filteredPaths.map((p) => (
                  <button
                    key={p}
                    type="button"
                    onClick={() => insertPathRef(p)}
                    className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left font-mono text-[12px] hover:bg-hover"
                  >
                    <FileTypeIcon name={p} kind="file" size={14} />
                    <span className="truncate">{p}</span>
                  </button>
                ))
              )}
            </div>
          )}

          {/* Top Inline Capsule Row: Target + WorkspaceScope + Engine */}
          <div className="flex flex-wrap items-center gap-1.5">
            {/* Target Bot/Group Capsule */}
            <Popover open={targetPopoverOpen} onOpenChange={setTargetPopoverOpen}>
              <PopoverTrigger asChild>
                <Button size="xs" variant="quiet" data-target-capsule>
                  <Icon name={target?.kind === 'group_chat' ? 'users' : 'bot'} size={12} />
                  <span>{targetName}</span>
                  <Icon name="chevron-down" size={11} className="text-ink-3" />
                </Button>
              </PopoverTrigger>
              <PopoverContent align="start" className="w-60 p-1.5">
                <div className="px-2 py-1 text-[11px] text-ink-3">{t('bots.sectionBots')}</div>
                {bots.map((b) => (
                  <button
                    key={b.bot_id}
                    type="button"
                    onClick={() => {
                      setTargetPopoverOpen(false)
                      void createNewSession({ kind: 'direct_bot', bot_id: b.bot_id }, workspace, b.display_name)
                    }}
                    className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[12.5px] hover:bg-hover"
                  >
                    <Avatar agentId={b.bot_id} name={b.display_name} size={18} />
                    <span className="flex-1 truncate">{b.display_name}</span>
                  </button>
                ))}
                {groups.length > 0 && (
                  <>
                    <div className="mt-1 border-t border-line-soft px-2 pt-1.5 pb-1 text-[11px] text-ink-3">
                      {t('bots.sectionGroups')}
                    </div>
                    {groups.map((g) => (
                      <button
                        key={g.group_id}
                        type="button"
                        onClick={() => {
                          setTargetPopoverOpen(false)
                          void createNewSession({ kind: 'group_chat', group_id: g.group_id }, workspace, g.display_name)
                        }}
                        className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[12.5px] hover:bg-hover"
                      >
                        <Icon name="users" size={14} className="text-ink-2" />
                        <span className="flex-1 truncate">{g.display_name}</span>
                      </button>
                    ))}
                  </>
                )}
              </PopoverContent>
            </Popover>

            {/* WorkspaceScope Capsule */}
            <Popover open={workspacePopoverOpen} onOpenChange={setWorkspacePopoverOpen}>
              <PopoverTrigger asChild>
                <Button size="xs" variant="quiet" data-workspace-capsule>
                  <Icon name="folder" size={12} />
                  {workspace.kind === 'unbound' ? (
                    <span>{t('chat.workspaceUnbound')}</span>
                  ) : (
                    <>
                      <span className="font-mono">{workspace.display_name}</span>
                      {workspace.kind === 'git_repo' && workspace.branch && (
                        <span className="inline-flex items-center gap-0.5 font-mono text-[11px] text-ink-3">
                          <Icon name="branch" size={11} />
                          {workspace.branch}
                        </span>
                      )}
                      {workspace.kind === 'git_repo' && workspace.dirty_count > 0 && (
                        <span className="text-[11px] text-orange-ink">
                          {t('chat.workspaceDirty', { count: workspace.dirty_count })}
                        </span>
                      )}
                    </>
                  )}
                </Button>
              </PopoverTrigger>
              <PopoverContent align="start" className="w-80 p-3">
                <div className="mb-2 flex items-center justify-between gap-2">
                  <span className="text-[12.5px] font-medium text-ink">{t('chat.workspaceBindPrompt')}</span>
                  {!isTauriMode && (
                    <Badge variant="neutral" data-slot="workspace-demo-badge">
                      {t('chat.workspaceDemoBadge')}
                    </Badge>
                  )}
                </div>

                <div className="flex flex-col gap-2.5">
                  <Button
                    size="xs"
                    variant="primary"
                    loading={pickingWorkspace}
                    data-workspace-pick-btn
                    onClick={async () => {
                      const res = await pickAndBindWorkspace(activeSessionId)
                      if (res?.status === 'bound') {
                        setWorkspacePopoverOpen(false)
                      }
                    }}
                    className="w-full justify-center"
                  >
                    <Icon name="folder" size={12} />
                    {t('chat.workspacePickFolder')}
                  </Button>

                  <div className="flex flex-col gap-1" data-slot="trusted-workspace-list">
                    <div className="text-[11px] font-medium text-ink-3">
                      {t('chat.workspaceTrustedHeading')}
                    </div>
                    {trustedWorkspaces.length === 0 ? (
                      <div className="rounded-[var(--r-xs)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-3">
                        {t('chat.workspaceEmptyTrusted')}
                      </div>
                    ) : (
                      trustedWorkspaces.map((ws) => {
                        const isCurrent = workspace.kind !== 'unbound' && workspace.scope_id === ws.scope_id
                        return (
                          <div
                            key={ws.scope_id}
                            className="flex items-center gap-1 rounded-[7px] pr-1 hover:bg-hover"
                          >
                            <button
                              type="button"
                              data-trusted-workspace={ws.scope_id}
                              onClick={() => {
                                if (!activeSessionId) return
                                void bindWorkspace(activeSessionId, ws)
                                setWorkspacePopoverOpen(false)
                              }}
                              className="hx-focus flex h-8 min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[12px] text-ink"
                            >
                              <Icon name="folder" size={13} className="shrink-0 text-ink-2" />
                              <span className="min-w-0 flex-1 truncate font-mono">{ws.display_name}</span>
                              {ws.kind === 'git_repo' && ws.branch && (
                                <span className="font-mono text-[11px] text-ink-3">{ws.branch}</span>
                              )}
                              {isCurrent && <Icon name="check" size={12} className="shrink-0 text-accent-ink" />}
                            </button>
                            <IconButton
                              label={t('chat.workspaceUnbindPersistentAria', { name: ws.display_name })}
                              size="sm"
                              loading={unbindingWorkspaceId === ws.scope_id}
                              disabled={unbindingWorkspaceId !== null}
                              data-workspace-unbind-persistent={ws.scope_id}
                              onClick={() => void unbindWorkspace(ws.scope_id)}
                            >
                              <Icon name="trash" size={12} />
                            </IconButton>
                          </div>
                        )
                      })
                    )}
                  </div>

                  {workspace.kind !== 'unbound' && activeSessionId && (
                    <Button
                      size="xs"
                      variant="ghost"
                      className="justify-start text-red-ink"
                      data-workspace-unbind-btn
                      onClick={() => {
                        void detachWorkspace(activeSessionId)
                        setWorkspacePopoverOpen(false)
                      }}
                    >
                      <Icon name="close" size={12} />
                      {t('chat.workspaceDetachSession')}
                    </Button>
                  )}

                  {isTauriMode ? (
                    <div
                      role="note"
                      data-slot="workspace-tauri-hint"
                      className="rounded-[var(--r-xs)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-2"
                    >
                      {t('chat.workspaceDropOrPickHint')}
                    </div>
                  ) : (
                    <form
                      className="flex gap-1.5 border-t border-line-soft pt-2"
                      onSubmit={(e) => {
                        e.preventDefault()
                        if (!activeSessionId || !workspaceInput.trim()) return
                        void bindWorkspace(activeSessionId, makeDemoWorkspaceFromPath(workspaceInput))
                        setWorkspaceInput('')
                        setWorkspacePopoverOpen(false)
                      }}
                    >
                      <Input
                        value={workspaceInput}
                        onChange={(e) => setWorkspaceInput(e.target.value)}
                        placeholder={t('chat.workspaceBindPlaceholder')}
                        aria-label={t('chat.workspaceBindPlaceholder')}
                        data-workspace-path-input
                        className="h-7 font-mono text-[12px]"
                      />
                      <Button size="xs" variant="primary" type="submit" data-workspace-bind-submit>
                        {t('chat.workspaceBindApply')}
                      </Button>
                    </form>
                  )}
                </div>
              </PopoverContent>
            </Popover>

            {workspace.kind !== 'unbound' && activeSessionId && (
              <IconButton
                label={t('chat.workspaceDetach')}
                size="sm"
                onClick={() => void detachWorkspace(activeSessionId)}
              >
                <Icon name="close" size={12} />
              </IconButton>
            )}

            {/* Engine / Model Capsule */}
            <Popover open={backendPopoverOpen} onOpenChange={setBackendPopoverOpen}>
              <PopoverTrigger asChild>
                <Button size="xs" variant="quiet" className="ml-auto" data-backend-capsule>
                  <ProviderIcon iconKey={iconKeyForBackend(activeBackend?.backend_id)} size={16} />
                  <span className="font-mono text-[11.5px]">
                    {activeBackend?.display_name ?? t('chat.backendCapsule')} · {activeModel}
                  </span>
                  <Icon name="chevron-down" size={11} className="text-ink-3" />
                </Button>
              </PopoverTrigger>
              <PopoverContent align="end" className="w-72 p-2">
                <div className="mb-1.5 px-1.5 text-[11.5px] font-medium text-ink-2">
                  {t('chat.backendSwitchTitle')}
                </div>
                <div className="flex flex-col gap-1">
                  {backends.map((b) => {
                    const model = b.available_models[0] ?? 'default'
                    return (
                      <div key={b.backend_id} className="flex items-center justify-between gap-2 rounded-[7px] px-2 py-1.5 hover:bg-hover">
                        <div className="flex min-w-0 items-center gap-2">
                          <ProviderIcon iconKey={iconKeyForBackend(b.backend_id)} size={16} />
                          <div className="min-w-0">
                            <div className="truncate text-[12.5px] font-medium text-ink">{b.display_name}</div>
                            <div className="truncate font-mono text-[11px] text-ink-3">{model}</div>
                          </div>
                        </div>
                        <div className="flex shrink-0 gap-1">
                          <Button
                            size="xs"
                            variant="default"
                            onClick={() => void handleBackendSelect(b.backend_id, model, 'next_turn_only')}
                          >
                            {t('chat.backendSwitchNext')}
                          </Button>
                          {liveTurn && (
                            <Button
                              size="xs"
                              variant="primary"
                              onClick={() => void handleBackendSelect(b.backend_id, model, 'abort_and_handoff')}
                            >
                              {t('chat.backendSwitchNow')}
                            </Button>
                          )}
                        </div>
                      </div>
                    )
                  })}
                </div>
              </PopoverContent>
            </Popover>
          </div>

          {/* Attached UntrustedWebContent & File Reference Cards */}
          {attachments.length > 0 && (
            <div className="flex flex-col gap-1.5" data-slot="composer-attachments">
              {attachments.map((att, idx) => (
                <AttachmentCard
                  key={idx}
                  attachment={att}
                  onRemove={activeSessionId ? () => removeAttachment(activeSessionId, idx) : undefined}
                />
              ))}
            </div>
          )}

          {/* Textarea */}
          <textarea
            ref={textareaRef}
            data-composer-input
            rows={2}
            value={draft}
            onChange={(e) => handleDraftChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') {
                setMentionQuery(null)
                setPathQuery(null)
                return
              }
              // Respect IME composition state strictly (never prematurely send during CJK composition).
              if (e.key === 'Enter' && !e.shiftKey && !isComposingEvent(e)) {
                e.preventDefault()
                void handleSend()
              }
            }}
            placeholder={t('chat.composerPlaceholder')}
            aria-label={t('chat.composerPlaceholder')}
            className="w-full resize-none border-0 bg-transparent text-[14px] leading-[1.55] text-ink outline-none placeholder:text-ink-3"
          />

          {/* Bottom Composer Controls */}
          <div className="flex items-center gap-1.5">
            <Popover open={attachMenuOpen} onOpenChange={setAttachMenuOpen}>
              <PopoverTrigger asChild>
                <IconButton label={t('chat.attachMenu')} size="sm">
                  <Icon name="plus" size={15} />
                </IconButton>
              </PopoverTrigger>
              <PopoverContent align="start" className="w-56 p-1.5">
                <button
                  type="button"
                  onClick={() => {
                    setAttachMenuOpen(false)
                    setPathQuery('')
                  }}
                  className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-[12.5px] hover:bg-hover"
                >
                  <Icon name="file" size={14} className="text-ink-2" />
                  <span>{t('chat.attachPath')}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setAttachMenuOpen(false)
                    setMentionQuery('')
                  }}
                  className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-[12.5px] hover:bg-hover"
                >
                  <Icon name="bot" size={14} className="text-ink-2" />
                  <span>{t('chat.attachMention')}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setAttachMenuOpen(false)
                    setWorkspacePopoverOpen(true)
                  }}
                  className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-[12.5px] hover:bg-hover"
                >
                  <Icon name="folder" size={14} className="text-ink-2" />
                  <span>{t('chat.attachBindDir')}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setAttachMenuOpen(false)
                    setSidecarOpen(true)
                    setBrowserAnnotateMode(true)
                  }}
                  className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-[12.5px] hover:bg-hover"
                >
                  <Icon name="crosshair" size={14} className="text-ink-2" />
                  <span>{t('chat.attachOpenBrowser')}</span>
                </button>
              </PopoverContent>
            </Popover>

            <IconButton label={t('chat.attachPath')} size="sm" onClick={() => setPathQuery('')}>
              <Icon name="file-code" size={14} />
            </IconButton>
            <IconButton label={t('chat.attachMention')} size="sm" onClick={() => setMentionQuery('')}>
              <Icon name="bot" size={14} />
            </IconButton>

            <span className="ml-auto font-mono text-[11px] text-ink-3 tabular-nums">
              {t('chat.contextUsage', { pct: Math.min(98, 12 + entries.length * 4) })}
            </span>

            {liveTurn ? (
              <Button
                size="sm"
                variant="danger"
                onClick={() => activeSessionId && void cancelActiveTurn(activeSessionId)}
              >
                <Icon name="pause" size={13} />
                {t('chat.stop')}
              </Button>
            ) : (
              <Button
                size="sm"
                variant="ink"
                data-send-btn
                disabled={!draft.trim() && attachments.length === 0}
                onClick={() => void handleSend()}
              >
                <Icon name="send" size={13} />
                {t('chat.send')}
              </Button>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}
