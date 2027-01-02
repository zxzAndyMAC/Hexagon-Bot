// P0-1 Unified 44px (h-11) ChatHeader across ALL chat contexts (Single-Bot, Instant, Group, Cold-Start).
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  Check,
  ChevronDown,
  Code2,
  Columns2,
  Columns3,
  Download,
  ExternalLink,
  GitBranch,
  Layers,
  LayoutGrid,
  MoreHorizontal,
  PanelRightOpen,
  Pencil,
  RectangleHorizontal,
  Terminal,
  X,
} from 'lucide-react'
import type { Bot, BotId, Group, SessionId, WorkspaceScope } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { stripLeadingEmoji } from '@/lib/grapheme'
import { selectSessionContextEpochBucket } from '@/stores/sessionEpochSlice'
import { formatPreferredEditorName } from '@/lib/projectIdeActions'
import type { SplitLayoutMode } from '@/stores/splitPaneSlice'
import { paneCountForLayout } from '@/stores/splitPaneSlice'
import { isMacDesktopTauri } from '@/transport'
import type { BoundWorkspaceScope } from '@/lib/workspaceScope'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { computeDownwardPopoverStyle } from '@/components/shell/popoverPosition'
import { ManagedProcessesPopover } from '@/components/shell/ManagedProcessesPopover'
import { UpdateCenterPopover } from '@/components/shell/UpdateCenterPopover'
import { Icon } from '@/components/Icon'
import { IconButton } from '@/components/ui/icon-button'
import { Dot } from '@/components/ui/dot'
import { Button } from '@/components/ui/button'
import { isDriverUnsupported } from '@/components/engines/enginesHelpers'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { GroupAvatar } from '@/components/ui/GroupAvatar'
import { Input } from '@/components/ui/input'
import { GroupChatHeaderControls } from './GroupChatOverlays'
import { ChatTargetPopover, ChatWorkspacePopover } from './ChatHeaderPopovers'
import { EpochHistoryDrawer } from './EpochHistoryDrawer'
import { ShadowPrecompactBadge } from './ShadowPrecompactBadge'

const SPLIT_OPTIONS: { id: SplitLayoutMode; labelKey: string; icon: typeof Columns2 }[] = [
  { id: '1x1', labelKey: 'chat.split1x1', icon: RectangleHorizontal },
  { id: '1x2', labelKey: 'chat.split1x2', icon: Columns2 },
  { id: '1x3', labelKey: 'chat.split1x3', icon: Columns3 },
  { id: '2x2', labelKey: 'chat.split2x2', icon: LayoutGrid },
]

export interface ChatHeaderProps {
  sessionId: SessionId | null
  sessionTitle: string
  isColdStart: boolean
  isStreaming: boolean
  target: { kind: 'direct_bot'; bot_id: BotId } | { kind: 'group_chat'; group_id: string } | undefined
  targetName: string
  activeBot: Bot | null
  activeGroup: Group | null
  activeGroupMembers: Bot[]
  workspace: WorkspaceScope
  trustedWorkspaces: BoundWorkspaceScope[]
  isTauriMode: boolean
  macOverride?: boolean
  openPopover: 'target' | 'workspace' | 'backend' | null
  onOpenPopoverChange: (next: 'target' | 'workspace' | 'backend' | null) => void
  onPopoverCloseAutoFocus: (e: Event) => void
  onPickTarget: (
    nextTarget: { kind: 'direct_bot'; bot_id: BotId } | { kind: 'group_chat'; group_id: string },
    title: string,
  ) => void
}

export function ChatHeader({
  sessionId,
  sessionTitle,
  isColdStart,
  isStreaming,
  target,
  targetName,
  activeBot,
  activeGroup,
  activeGroupMembers,
  workspace,
  trustedWorkspaces,
  isTauriMode,
  macOverride,
  openPopover,
  onOpenPopoverChange,
  onPopoverCloseAutoFocus,
  onPickTarget,
}: ChatHeaderProps) {
  const { t } = useTranslation()
  const updateSessionMeta = useAppStore((s) => s.updateSessionMeta)
  const sessions = useAppStore((s) => s.sessions)
  const selectSession = useAppStore((s) => s.selectSession)
  const downloadSessionMarkdown = useAppStore((s) => s.downloadSessionMarkdown)
  const sidecarOpen = useAppStore((s) => s.sidecarOpen)
  const toggleBrowserSidecar = useAppStore((s) => s.toggleBrowserSidecar)
  const sidebarCollapsed = useAppStore((s) => s.sidebarCollapsed)
  const toggleSidebar = useAppStore((s) => s.toggleSidebar)
  const splitLayout = useAppStore((s) => s.splitLayout)
  const setSplitLayout = useAppStore((s) => s.setSplitLayout)
  const preferredEditor = useAppStore((s) => s.appSettings.preferred_editor)
  const openProjectInBuiltinIde = useAppStore((s) => s.openProjectInBuiltinIde)
  const openProjectInExternalEditor = useAppStore((s) => s.openProjectInExternalEditor)
  const openProjectInTerminal = useAppStore((s) => s.openProjectInTerminal)
  const bots = useAppStore((s) => s.bots)
  const contextEpochBucket = useAppStore((s) => selectSessionContextEpochBucket(s.contextEpochsBySession, sessionId))
  const refreshContextEpochs = useAppStore((s) => s.refreshContextEpochs)
  const setContextEpochDrawerOpen = useAppStore((s) => s.setContextEpochDrawerOpen)
  const backends = useAppStore((s) => s.backends)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const cliLease = useAppStore((s) => (sessionId ? (s.cliLeaseBySession[sessionId] ?? null) : null))
  const cliLeasePhase = useAppStore((s) =>
    sessionId
      ? (s.cliLeasePhaseBySession[sessionId] ?? s.cliLeaseBySession[sessionId]?.state ?? 'structured_active')
      : 'structured_active',
  )
  const cliLeaseBusy = useAppStore((s) => (sessionId ? Boolean(s.cliLeaseBusyBySession[sessionId]) : false))
  const claudeDriftSummary = useAppStore((s) =>
    sessionId ? (s.claudeEpochRecommendationBySession[sessionId] ?? null) : null,
  )
  const cliAdapterManifests = useAppStore((s) => s.cliAdapterManifests)
  const refreshCliInteropLease = useAppStore((s) => s.refreshCliInteropLease)
  const switchSessionToCliPty = useAppStore((s) => s.switchSessionToCliPty)
  const reconcileSessionCliPtyExit = useAppStore((s) => s.reconcileSessionCliPtyExit)
  const triggerClaudeDriftNewEpoch = useAppStore((s) => s.triggerClaudeDriftNewEpoch)
  const dismissClaudeEpochRecommendation = useAppStore((s) => s.dismissClaudeEpochRecommendation)
  const snapshotDividerCount = useAppStore((s) => {
    if (!sessionId) return 0
    const list = s.snapshots[sessionId]?.entries
    if (!list) return 0
    let count = 0
    for (let i = 0; i < list.length; i += 1) {
      const k = list[i].kind
      if (k.kind === 'context_epoch_divider' && k.undo_state !== 'reverted') count += 1
    }
    return count
  })
  const macDesktop = isMacDesktopTauri(macOverride)
  const showCollapsedTitlebarControls = sidebarCollapsed && macDesktop
  const isGroupHeader = Boolean(activeGroup)
  const isDenseHeader = Boolean(activeGroup || showCollapsedTitlebarControls)
  const secondaryShowCls = isGroupHeader
    ? '@[760px]:inline-flex'
    : showCollapsedTitlebarControls
      ? '@[680px]:inline-flex'
      : '@[460px]:inline-flex'
  const overflowHideCls = isGroupHeader
    ? '@[760px]:hidden'
    : showCollapsedTitlebarControls
      ? '@[680px]:hidden'
      : '@[460px]:hidden'
  const epochTextShowCls = isDenseHeader ? '@[640px]:inline' : '@md:inline'
  const cliTextShowCls = isGroupHeader ? '@[960px]:inline' : '@2xl:inline'
  const ideTextShowCls = isDenseHeader ? '@[960px]:inline' : '@xl:inline'
  const editorName = formatPreferredEditorName(preferredEditor)
  const externalEditorLabel = editorName
    ? t('projects.openInExternalEditorNamed', { editor: editorName })
    : t('projects.openInExternalEditor')

  const avatarHashes = [
    ...(activeBot?.avatar?.hash ? [activeBot.avatar.hash] : []),
    ...(activeGroup?.avatar?.hash ? [activeGroup.avatar.hash] : []),
    ...activeGroupMembers.map((m) => m.avatar?.hash),
  ]
  const resolveAvatar = useAvatarResolver(avatarHashes)

  const [renaming, setRenaming] = useState(false)
  const [titleDraft, setTitleDraft] = useState(sessionTitle)
  const [splitMenuOpen, setSplitMenuOpen] = useState(false)
  const [splitMenuPos, setSplitMenuPos] = useState<CSSProperties | null>(null)
  const splitTriggerRef = useRef<HTMLButtonElement | null>(null)
  const splitPopRef = useRef<HTMLDivElement | null>(null)
  const [overflowMenuOpen, setOverflowMenuOpen] = useState(false)
  const [overflowMenuPos, setOverflowMenuPos] = useState<CSSProperties | null>(null)
  const overflowTriggerRef = useRef<HTMLButtonElement | null>(null)
  const overflowPopRef = useRef<HTMLDivElement | null>(null)
  const epochHistoryTriggerRef = useRef<HTMLButtonElement | null>(null)

  useEffect(() => {
    if (!sessionId || isColdStart) return
    void refreshContextEpochs(sessionId, true)
  }, [sessionId, isColdStart, snapshotDividerCount, refreshContextEpochs])

  useEffect(() => {
    if (!sessionId || isColdStart) return
    void refreshCliInteropLease(sessionId)
  }, [sessionId, isColdStart, refreshCliInteropLease])

  const distinctSegmentNos = new Set(
    contextEpochBucket.contextEpochs.filter((item) => item.status !== 'reverted').map((item) => item.epoch_no),
  )
  const totalSegmentCount = Math.max(distinctSegmentNos.size, snapshotDividerCount > 0 ? snapshotDividerCount + 1 : 1)
  const activeSegmentNo = distinctSegmentNos.size > 0 ? Math.max(...distinctSegmentNos) : totalSegmentCount
  const showEpochHistoryPill = Boolean(sessionId && totalSegmentCount >= 2)

  useLayoutEffect(() => {
    if (!splitMenuOpen) return
    const update = () => setSplitMenuPos(computeDownwardPopoverStyle(splitTriggerRef.current, 200, true))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [splitMenuOpen])

  useEffect(() => {
    if (!splitMenuOpen) return
    const onDown = (e: MouseEvent) => {
      const node = e.target as Node
      if (splitTriggerRef.current?.contains(node) || splitPopRef.current?.contains(node)) return
      setSplitMenuOpen(false)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setSplitMenuOpen(false)
    }
    document.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [splitMenuOpen])

  useLayoutEffect(() => {
    if (!overflowMenuOpen) return
    const update = () => setOverflowMenuPos(computeDownwardPopoverStyle(overflowTriggerRef.current, 210, true))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [overflowMenuOpen])

  useEffect(() => {
    if (!overflowMenuOpen) return
    const onDown = (e: MouseEvent) => {
      const node = e.target as Node
      if (overflowTriggerRef.current?.contains(node) || overflowPopRef.current?.contains(node)) return
      setOverflowMenuOpen(false)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOverflowMenuOpen(false)
    }
    document.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [overflowMenuOpen])

  const commitRename = async () => {
    const trimmed = titleDraft.trim()
    setRenaming(false)
    if (sessionId && trimmed && trimmed !== sessionTitle) {
      await updateSessionMeta(sessionId, { title: trimmed })
    }
  }

  const activeSummary = sessionId ? sessions.find((s) => s.session_id === sessionId) : undefined
  const parentSessionId = activeSummary?.parent_session_id ?? null
  const parentSession = parentSessionId ? sessions.find((s) => s.session_id === parentSessionId) ?? null : null
  const forkedFromSeq = activeSummary?.forked_from_seq ?? null
  const paneCount = paneCountForLayout(splitLayout)
  const isSplitActive = paneCount > 1
  const SplitIcon = splitLayout === '1x3' ? Columns3 : splitLayout === '2x2' ? LayoutGrid : Columns2

  const primaryBotForCli = activeBot ?? activeGroupMembers[0] ?? null
  const primaryChainForCli = primaryBotForCli
    ? fallbackChains.find((c) => c.chain_id === primaryBotForCli.fallback_chain_id)
    : undefined
  const primaryBackendForCli = primaryChainForCli?.slots[0]
    ? backends.find((b) => b.backend_id === primaryChainForCli.slots[0].backend_id) ?? null
    : null
  const enabledTier0Manifest = cliAdapterManifests.find((m) => m.enabled !== false) ?? null
  const hasEligibleNativeBackend = Boolean(
    primaryBackendForCli &&
      (primaryBackendForCli.kind === 'cli' || primaryBackendForCli.kind === 'acp') &&
      !isDriverUnsupported(primaryBackendForCli),
  )
  const canSwitchToCli = Boolean(
    sessionId &&
      !isColdStart &&
      primaryBotForCli &&
      (hasEligibleNativeBackend || enabledTier0Manifest !== null),
  )
  const isCliOwner = cliLeasePhase === 'cli_pty_owner'
  const canRetryCliReturn = cliLeasePhase === 'error' && Boolean(cliLease?.lease_id)
  const isCliTransitioning =
    cliLeaseBusy || cliLeasePhase === 'quiescing_for_cli' || cliLeasePhase === 'reconciling_on_exit'

  const handleToggleNativeCli = () => {
    if (!sessionId || !primaryBotForCli || isCliTransitioning) return
    if (isCliOwner || canRetryCliReturn) {
      void reconcileSessionCliPtyExit(sessionId, cliLease?.lease_id ?? null, null)
      return
    }
    if (!canSwitchToCli || isStreaming) return
    void switchSessionToCliPty(sessionId, primaryBotForCli.bot_id, {
      manifestId: hasEligibleNativeBackend ? null : enabledTier0Manifest?.manifest_id ?? null,
    })
  }

  return (
    <div className="flex shrink-0 flex-col">
    <header
      data-slot="chat-header"
      data-tauri-drag-region=""
      className={[
        '@container flex h-11 min-w-0 shrink-0 items-center justify-between gap-0 @[560px]:gap-2 overflow-hidden border-b border-line bg-page select-none',
        showCollapsedTitlebarControls ? 'pr-2.5 @[560px]:pr-4 pl-0' : 'px-2.5 @[420px]:px-4',
      ].join(' ')}
    >
      <div
        data-slot="chat-header-leading"
        data-tauri-drag-region=""
        className="flex h-full min-w-0 flex-1 items-center gap-1.5 @[560px]:gap-2 overflow-hidden"
      >
        {showCollapsedTitlebarControls && (
          <div
            data-slot="sidebar-brand-row"
            data-collapsed-titlebar-controls="true"
            className="flex h-full shrink-0 items-center gap-0.5 border-r border-line-soft pr-2 pl-[24px]"
          >
            <IconButton label={t('sidebar.expand')} action="toggleSidebar" size="sm" onClick={toggleSidebar}>
              <Icon name="panel-left" size={14} />
            </IconButton>
            <UpdateCenterPopover compact />
          </div>
        )}
        {activeGroup ? (
          <div className="shrink-0">
            <GroupAvatar
              name={activeGroup.display_name}
              members={activeGroupMembers.map((m) => ({
                id: m.bot_id,
                name: m.display_name,
                colorToken: m.color_token,
                customAvatar: resolveAvatar('bot', m.bot_id, m.avatar?.hash),
              }))}
              customAvatar={resolveAvatar('group', activeGroup.group_id, activeGroup.avatar?.hash)}
              variant="list"
              cutoutBg="page"
              isStreaming={isStreaming}
            />
          </div>
        ) : activeBot ? (
          <div className="shrink-0">
            <BotAvatarWithPresence
              id={activeBot.bot_id}
              name={activeBot.display_name}
              colorToken={activeBot.color_token}
              customAvatar={resolveAvatar('bot', activeBot.bot_id, activeBot.avatar?.hash)}
              status={isStreaming ? 'working' : 'idle'}
              variant="list"
              cutoutBg="page"
            />
          </div>
        ) : null}

        {sessionId &&
          (renaming ? (
            <form
              onSubmit={(e) => {
                e.preventDefault()
                void commitRename()
              }}
              className="flex min-w-0 shrink items-center"
            >
              <Input
                autoFocus
                data-chat-title-input
                value={titleDraft}
                onChange={(e) => setTitleDraft(e.target.value)}
                onBlur={() => void commitRename()}
                onKeyDown={(e) => {
                  if (e.key === 'Escape') setRenaming(false)
                }}
                aria-label={t('chat.renameSession')}
                className="h-6 w-32 text-[12.5px] @md:w-44"
              />
            </form>
          ) : (
            <button
              type="button"
              data-chat-title-btn
              title={t('chat.renameSession')}
              onClick={() => {
                setTitleDraft(sessionTitle)
                setRenaming(true)
              }}
              className="group/title hx-focus inline-flex flex-1 min-w-0 @[180px]:min-w-[72px] @[220px]:min-w-[88px] @[360px]:min-w-[112px] max-w-[160px] shrink cursor-pointer items-center gap-1 rounded-[6px] px-1.5 py-0.5 text-left text-[13px] font-medium text-ink transition-colors hover:bg-hover @lg:max-w-[200px]"
            >
              <span className="block min-w-0 flex-1 truncate">{stripLeadingEmoji(sessionTitle)}</span>
              <Pencil className="hidden size-3 shrink-0 text-ink-3 group-hover/title:inline-block" />
            </button>
          ))}

        <ChatTargetPopover
          open={openPopover === 'target'}
          isColdStart={isColdStart}
          target={target}
          targetName={stripLeadingEmoji(targetName)}
          dense={isDenseHeader}
          onOpenChange={(open) => onOpenPopoverChange(open ? 'target' : openPopover === 'target' ? null : openPopover)}
          onCloseAutoFocus={onPopoverCloseAutoFocus}
          onPickTarget={onPickTarget}
        />

        <ChatWorkspacePopover
          open={openPopover === 'workspace'}
          sessionId={sessionId}
          workspace={workspace}
          trustedWorkspaces={trustedWorkspaces}
          isTauriMode={isTauriMode}
          dense={isDenseHeader}
          onOpenChange={(open) =>
            onOpenPopoverChange(open ? 'workspace' : openPopover === 'workspace' ? null : openPopover)
          }
          onCloseAutoFocus={onPopoverCloseAutoFocus}
        />

        {workspace.kind !== 'unbound' && (
          <div
            data-slot="chat-header-ide-controls"
            className="hidden h-[26px] shrink-0 items-center gap-0.5 rounded-full bg-inset p-0.5 ring-1 ring-line-soft @lg:inline-flex"
          >
            <button
              type="button"
              data-header-open-builtin-ide
              aria-label={t('projects.openInBuiltinIde')}
              title={t('projects.openInBuiltinIde')}
              onClick={() => void openProjectInBuiltinIde(workspace.scope_id)}
              className={[
                'hx-focus inline-flex h-[22px] max-w-[96px] cursor-pointer items-center gap-1 rounded-full px-1.5 text-[11px] font-medium text-ink-2 transition-colors hover:bg-hover hover:text-ink',
                isDenseHeader ? '@[960px]:px-2' : '@xl:px-2',
              ].join(' ')}
            >
              <Code2 className="size-3 shrink-0" />
              <span className={['hidden min-w-0 truncate', ideTextShowCls].join(' ')}>{t('projects.ideShortBtn')}</span>
            </button>
            <button
              type="button"
              data-header-open-external-editor
              aria-label={externalEditorLabel}
              title={externalEditorLabel}
              onClick={() => void openProjectInExternalEditor(workspace.scope_id)}
              className="hx-focus inline-flex size-[22px] shrink-0 cursor-pointer items-center justify-center rounded-full text-ink-2 transition-colors hover:bg-hover hover:text-ink"
            >
              <ExternalLink className="size-3" />
            </button>
            <button
              type="button"
              data-header-open-terminal
              aria-label={t('projects.openInTerminal')}
              title={t('projects.openInTerminal')}
              onClick={() => void openProjectInTerminal(workspace.scope_id)}
              className="hx-focus inline-flex size-[22px] shrink-0 cursor-pointer items-center justify-center rounded-full text-ink-2 transition-colors hover:bg-hover hover:text-ink"
            >
              <Terminal className="size-3" />
            </button>
          </div>
        )}

        {parentSessionId && (
          parentSession ? (
            <button
              type="button"
              data-branch-lineage-pill
              data-parent-session-id={parentSessionId}
              title={t('sessions.branchJumpParent', { title: parentSession.title })}
              onClick={() => void selectSession(parentSessionId)}
              className="hx-focus hidden h-6 max-w-[160px] shrink-0 cursor-pointer items-center gap-1 rounded-full bg-inset px-2 text-[11px] text-ink-2 ring-1 ring-line-soft transition-colors hover:bg-hover hover:text-ink @lg:inline-flex"
            >
              <GitBranch className="size-3 shrink-0 text-ink-3" />
              <span className="min-w-0 truncate">
                {forkedFromSeq != null
                  ? t('sessions.branchFromSeq', { seq: forkedFromSeq })
                  : t('sessions.branchParentLabel')}
              </span>
            </button>
          ) : (
            <span
              data-branch-lineage-pill
              data-parent-session-id={parentSessionId}
              className="hidden h-6 max-w-[160px] shrink-0 items-center gap-1 rounded-full bg-inset px-2 text-[11px] text-ink-3 ring-1 ring-line-soft @lg:inline-flex"
            >
              <GitBranch className="size-3 shrink-0" />
              <span className="min-w-0 truncate">
                {forkedFromSeq != null
                  ? t('sessions.branchFromSeq', { seq: forkedFromSeq })
                  : t('sessions.branchParentLabel')}
              </span>
            </span>
          )
        )}
      </div>

      <div data-slot="chat-header-actions" className="ml-2 flex shrink-0 items-center gap-1.5 bg-page">
        <ShadowPrecompactBadge sessionId={sessionId} />
        {showEpochHistoryPill && sessionId && (
          <button
            ref={epochHistoryTriggerRef}
            type="button"
            data-epoch-history-trigger
            aria-haspopup="dialog"
            aria-expanded={contextEpochBucket.drawerOpen}
            aria-label={t('contextSegment.segmentN', { n: activeSegmentNo })}
            title={t('contextSegment.segmentN', { n: activeSegmentNo })}
            onClick={() => setContextEpochDrawerOpen(sessionId, !contextEpochBucket.drawerOpen)}
            className={[
              'hx-focus hidden h-[26px] shrink-0 cursor-pointer items-center gap-1 rounded-full px-1.5 text-[12px] ring-1 transition-colors @[380px]:inline-flex @[640px]:px-2.5',
              contextEpochBucket.drawerOpen
                ? 'bg-hover-2 text-ink ring-line-strong'
                : 'bg-inset text-ink-2 ring-line-soft hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            <Layers className="size-[13px] shrink-0" aria-hidden="true" />
            <span className={['hidden whitespace-nowrap', epochTextShowCls].join(' ')}>
              {t('contextSegment.segmentN', { n: activeSegmentNo })}
            </span>
            <ChevronDown className="size-3 shrink-0 text-ink-3" aria-hidden="true" />
          </button>
        )}

        {activeGroup && sessionId && <GroupChatHeaderControls group={activeGroup} sessionId={sessionId} />}

        {sessionId && !isColdStart && (
          <button
            type="button"
            data-d61-cli-toggle-btn
            data-d61-lease-state={cliLeasePhase}
            disabled={isCliTransitioning || (!isCliOwner && !canRetryCliReturn && (!canSwitchToCli || isStreaming))}
            aria-label={
              isCliOwner || canRetryCliReturn
                ? t('cliInterop.returnToChat')
                : canSwitchToCli
                  ? t('cliInterop.switchToCli')
                  : t('cliInterop.noEligibleCliTitle')
            }
            title={
              isCliOwner || canRetryCliReturn
                ? t('cliInterop.returnToChat')
                : canSwitchToCli
                  ? t('cliInterop.switchToCli')
                  : t('cliInterop.noEligibleCliTitle')
            }
            onClick={handleToggleNativeCli}
            className={[
              'hx-focus hidden h-[26px] shrink-0 items-center gap-1.5 rounded-full px-2 text-[11.5px] ring-1 transition-colors',
              secondaryShowCls,
              isGroupHeader ? '@[960px]:px-2.5' : '@2xl:px-2.5',
              isCliOwner || canRetryCliReturn
                ? 'cursor-pointer bg-hover-2 font-medium text-ink ring-line-strong'
                : isCliTransitioning || (!canSwitchToCli || isStreaming)
                  ? 'cursor-not-allowed bg-inset text-ink-3 opacity-60 ring-line-soft'
                  : 'cursor-pointer bg-inset text-ink-2 ring-line-soft hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            {isCliOwner ? (
              <Dot tone="on" pulse />
            ) : (
              <Terminal className="size-3 shrink-0" aria-hidden="true" />
            )}
            <span className={['hidden whitespace-nowrap', cliTextShowCls].join(' ')}>
              {cliLeasePhase === 'quiescing_for_cli'
                ? t('cliInterop.switchingToCli')
                : cliLeasePhase === 'reconciling_on_exit'
                  ? t('cliInterop.reconcilingExit')
                  : isCliOwner || canRetryCliReturn
                    ? t('cliInterop.returnToChat')
                    : t('cliInterop.switchToCli')}
            </span>
          </button>
        )}

        {!(isColdStart && workspace.kind === 'unbound') && (
          <div className={['hidden shrink-0 items-center', secondaryShowCls].join(' ')}>
            <ManagedProcessesPopover sessionId={sessionId} />
          </div>
        )}

        {sessionId && !isColdStart && (
          <button
            type="button"
            data-chat-export-markdown-btn
            aria-label={t('sessions.exportMarkdown')}
            title={t('sessions.exportMarkdown')}
            onClick={() => void downloadSessionMarkdown(sessionId)}
            className={[
              'hx-focus hidden size-7 shrink-0 cursor-pointer items-center justify-center rounded-[7px] text-ink-2 transition-colors hover:bg-hover hover:text-ink',
              secondaryShowCls,
            ].join(' ')}
          >
            <Download className="size-3.5" />
          </button>
        )}

        {(!(isColdStart && workspace.kind === 'unbound' && sessions.length <= 1) || isSplitActive) && (
          <button
            ref={splitTriggerRef}
            type="button"
            data-split-pane-btn
            aria-haspopup="menu"
            aria-expanded={splitMenuOpen}
            aria-label={t('chat.splitLayout')}
            title={`${t('chat.splitLayout')}${isSplitActive ? ` (${paneCount})` : ''}`}
            onClick={() => setSplitMenuOpen((v) => !v)}
            className={[
              'hx-focus hidden size-7 shrink-0 cursor-pointer items-center justify-center rounded-[7px] transition-colors',
              secondaryShowCls,
              isSplitActive || splitMenuOpen
                ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
                : 'text-ink-2 hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            <SplitIcon className="size-3.5" />
          </button>
        )}

        {sessionId && (
          <button
            ref={overflowTriggerRef}
            type="button"
            data-chat-header-overflow-btn
            aria-haspopup="menu"
            aria-expanded={overflowMenuOpen}
            aria-label={t('chat.headerMoreActions')}
            title={t('chat.headerMoreActions')}
            onClick={() => setOverflowMenuOpen((v) => !v)}
            className={[
              'hx-focus inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[7px] transition-colors',
              overflowHideCls,
              overflowMenuOpen
                ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
                : 'text-ink-2 hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            <MoreHorizontal className="size-3.5" />
          </button>
        )}

        {!sidecarOpen && (
          <IconButton
            data-workbench-toggle-btn
            label={t('workbench.expandRight')}
            action="toggleBrowserSidecar"
            onClick={toggleBrowserSidecar}
            className="rounded-[7px]"
          >
            <PanelRightOpen className="size-[15px]" />
          </IconButton>
        )}
      </div>

      {overflowMenuOpen &&
        overflowMenuPos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={overflowPopRef}
            style={overflowMenuPos}
            role="menu"
            data-slot="chat-header-overflow-menu"
            aria-label={t('chat.headerMoreActions')}
            className="hx-reveal z-[80] flex min-w-[190px] flex-col gap-0.5 rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            {showEpochHistoryPill && sessionId && (
              <button
                type="button"
                role="menuitem"
                data-overflow-epoch-history
                onClick={() => {
                  setOverflowMenuOpen(false)
                  setContextEpochDrawerOpen(sessionId, !contextEpochBucket.drawerOpen)
                }}
                className="flex w-full cursor-pointer items-center gap-2 rounded-[7px] px-2.5 py-1.5 text-left text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
              >
                <Layers className="size-3.5 shrink-0 text-ink-3" />
                <span className="truncate">{t('contextSegment.segmentN', { n: activeSegmentNo })}</span>
              </button>
            )}
            {workspace.kind !== 'unbound' && (
              <>
                <button
                  type="button"
                  role="menuitem"
                  data-overflow-open-ide
                  onClick={() => {
                    setOverflowMenuOpen(false)
                    void openProjectInBuiltinIde(workspace.scope_id)
                  }}
                  className="flex w-full cursor-pointer items-center gap-2 rounded-[7px] px-2.5 py-1.5 text-left text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
                >
                  <Code2 className="size-3.5 shrink-0 text-ink-3" />
                  <span className="truncate">{t('projects.openInBuiltinIde')}</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  data-overflow-open-external-editor
                  onClick={() => {
                    setOverflowMenuOpen(false)
                    void openProjectInExternalEditor(workspace.scope_id)
                  }}
                  className="flex w-full cursor-pointer items-center gap-2 rounded-[7px] px-2.5 py-1.5 text-left text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
                >
                  <ExternalLink className="size-3.5 shrink-0 text-ink-3" />
                  <span className="truncate">{externalEditorLabel}</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  data-overflow-open-terminal
                  onClick={() => {
                    setOverflowMenuOpen(false)
                    void openProjectInTerminal(workspace.scope_id)
                  }}
                  className="flex w-full cursor-pointer items-center gap-2 rounded-[7px] px-2.5 py-1.5 text-left text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
                >
                  <Terminal className="size-3.5 shrink-0 text-ink-3" />
                  <span className="truncate">{t('projects.openInTerminal')}</span>
                </button>
              </>
            )}
            {sessionId && !isColdStart && (
              <>
                <button
                  type="button"
                  role="menuitem"
                  data-overflow-cli-toggle
                  disabled={
                    isCliTransitioning || (!isCliOwner && !canRetryCliReturn && (!canSwitchToCli || isStreaming))
                  }
                  onClick={() => {
                    setOverflowMenuOpen(false)
                    handleToggleNativeCli()
                  }}
                  className="flex w-full cursor-pointer items-center gap-2 rounded-[7px] px-2.5 py-1.5 text-left text-[12px] text-ink-2 hover:bg-hover hover:text-ink disabled:cursor-not-allowed disabled:opacity-50"
                >
                  <Terminal className="size-3.5 shrink-0 text-ink-3" />
                  <span className="truncate">
                    {isCliOwner || canRetryCliReturn ? t('cliInterop.returnToChat') : t('cliInterop.switchToCli')}
                  </span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  data-overflow-export-markdown
                  onClick={() => {
                    setOverflowMenuOpen(false)
                    void downloadSessionMarkdown(sessionId)
                  }}
                  className="flex w-full cursor-pointer items-center gap-2 rounded-[7px] px-2.5 py-1.5 text-left text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
                >
                  <Download className="size-3.5 shrink-0 text-ink-3" />
                  <span className="truncate">{t('sessions.exportMarkdown')}</span>
                </button>
              </>
            )}
            {(!(isColdStart && workspace.kind === 'unbound' && sessions.length <= 1) || isSplitActive) && (
              <button
                type="button"
                role="menuitem"
                data-overflow-split-layout
                onClick={() => {
                  setOverflowMenuOpen(false)
                  setSplitMenuOpen(true)
                }}
                className="flex w-full cursor-pointer items-center gap-2 rounded-[7px] px-2.5 py-1.5 text-left text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
              >
                <SplitIcon className="size-3.5 shrink-0 text-ink-3" />
                <span className="truncate">{t('chat.splitLayout')}</span>
              </button>
            )}
          </div>,
          document.body,
        )}

      {splitMenuOpen &&
        splitMenuPos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={splitPopRef}
            style={splitMenuPos}
            role="menu"
            data-slot="split-layout-menu"
            aria-label={t('chat.splitLayout')}
            className="hx-reveal z-[80] rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="mb-1 flex items-center justify-between px-2 py-0.5 text-[10.5px] font-semibold text-ink-3">
              <span>{t('chat.splitLayout')}</span>
              <span className="font-mono tabular-nums">{paneCount}</span>
            </div>
            <div className="flex flex-col gap-0.5">
              {SPLIT_OPTIONS.map((opt) => {
                const OptIcon = opt.icon
                const selected = splitLayout === opt.id
                return (
                  <button
                    key={opt.id}
                    type="button"
                    role="menuitemradio"
                    aria-checked={selected}
                    data-split-option={opt.id}
                    onClick={() => {
                      setSplitLayout(opt.id)
                      setSplitMenuOpen(false)
                    }}
                    className={[
                      'flex w-full cursor-pointer items-center justify-between gap-2 rounded-[7px] px-2.5 py-1.5 text-left text-[12px] transition-colors',
                      selected ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                    ].join(' ')}
                  >
                    <span className="flex items-center gap-2">
                      <OptIcon className="size-3.5 shrink-0 text-ink-3" />
                      <span>{t(opt.labelKey)}</span>
                    </span>
                    {selected && <Check className="size-3.5 text-ink" />}
                  </button>
                )
              })}
            </div>
          </div>,
          document.body,
        )}
      {sessionId && (
        <EpochHistoryDrawer
          sessionId={sessionId}
          open={contextEpochBucket.drawerOpen}
          onClose={() => setContextEpochDrawerOpen(sessionId, false)}
          triggerRef={epochHistoryTriggerRef}
          bots={bots}
          isGroupChat={Boolean(activeGroup)}
          resolveBotAvatar={(botId, hash) => resolveAvatar('bot', botId, hash)}
        />
      )}
    </header>
    {sessionId && claudeDriftSummary && (
      <div
        role="status"
        data-slot="claude-drift-epoch-banner"
        className="flex flex-wrap items-center justify-between gap-2 border-b border-line border-l-2 border-l-[var(--orange)] bg-inset px-4 py-2 text-[12px] text-ink"
      >
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <AlertTriangle className="size-3.5 shrink-0 text-orange-ink" aria-hidden="true" />
          <span className="font-medium text-ink">{t('cliInterop.claudeEpochRecommendedTitle')}</span>
          <span className="truncate text-ink-2">{t('cliInterop.claudeEpochCaveat')}</span>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <Button
            size="xs"
            variant="primary"
            data-claude-drift-rotate-btn
            onClick={() => void triggerClaudeDriftNewEpoch(sessionId, primaryBotForCli?.bot_id ?? null)}
          >
            {t('cliInterop.startNewEpochBtn')}
          </Button>
          <button
            type="button"
            aria-label={t('common.close')}
            data-claude-drift-dismiss-btn
            onClick={() => dismissClaudeEpochRecommendation(sessionId)}
            className="hx-focus inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-ink"
          >
            <X className="size-3" />
          </button>
        </div>
      </div>
    )}
    </div>
  )
}
