// P0-1 Real Single-Client SplitChatPane (renders secondary split panes from store.sessions).
// Uses StyledSelect session switcher, calls refreshSessionSnapshot(sid) on demand, and shares
// the single existing daemon client (zero extra UDS connections).
import { useEffect, useMemo } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowUpLeft, X } from 'lucide-react'
import type { SessionId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { resolveEffectivePermissionMode } from '@/lib/effectivePermission'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { StyledSelect } from '@/components/ui/native-select'
import { ChatMessageList, type LiveTurnViewModel } from './ChatMessageList'

export function SplitChatPane({
  paneIndex,
  sessionId,
  focused,
  onFocus,
  onSelectSession,
  onPromotePrimary,
  onClose,
}: {
  paneIndex: number
  sessionId: SessionId | null
  focused: boolean
  onFocus: () => void
  onSelectSession: (sid: SessionId) => void
  onPromotePrimary: (sid: SessionId) => void
  onClose: () => void
}) {
  const { t } = useTranslation()
  const sessions = useAppStore((s) => s.sessions)
  const archivedSessions = useAppStore((s) => s.archivedSessions)
  const snapshots = useAppStore((s) => s.snapshots)
  const hydrationErrorsBySession = useAppStore((s) => s.hydrationErrorsBySession)
  const retryEntryFullTextHydration = useAppStore((s) => s.retryEntryFullTextHydration)
  const permissionModeBySession = useAppStore((s) => s.permissionModeBySession)
  const globalAutonomyCeiling = useAppStore((s) => s.appSettings.default_autonomy_tier ?? 'l1')
  const liveTurns = useAppStore((s) => s.liveTurns)
  const bots = useAppStore((s) => s.bots)
  const backends = useAppStore((s) => s.backends)
  const refreshSessionSnapshot = useAppStore((s) => s.refreshSessionSnapshot)
  const setReplyTo = useAppStore((s) => s.setReplyTo)
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile)
  const resolveToolApproval = useAppStore((s) => s.resolveToolApproval)
  const resolvingToolApprovalId = useAppStore((s) => s.resolvingToolApprovalId)

  const avatarHashes = useMemo(() => bots.map((b) => b.avatar?.hash), [bots])
  const resolveAvatar = useAvatarResolver(avatarHashes)

  const snapshot = sessionId ? snapshots[sessionId] : undefined
  const liveTurn = sessionId ? (liveTurns[sessionId] as LiveTurnViewModel | undefined) : undefined

  useEffect(() => {
    if (sessionId && !snapshot) {
      void refreshSessionSnapshot(sessionId)
    }
  }, [sessionId, snapshot, refreshSessionSnapshot])

  const sessionOptions = useMemo(
    () =>
      sessions
        .filter((s) => !s.archived)
        .map((s) => ({
          value: s.session_id,
          label: s.title,
        })),
    [sessions],
  )

  const entries = snapshot?.entries ?? []
  const paneSummary = snapshot?.summary ?? (sessionId ? sessions.find((s) => s.session_id === sessionId) : undefined)
  const isGroupChat = paneSummary?.target.kind === 'group_chat'
  const workspace = paneSummary?.workspace ?? { kind: 'unbound' as const }
  const workspaceBound = workspace.kind !== 'unbound'
  const paneTarget = paneSummary?.target
  const paneBot =
    paneTarget?.kind === 'direct_bot'
      ? bots.find((b) => b.bot_id === paneTarget.bot_id) ?? null
      : null
  const requestedPermissionMode =
    paneSummary?.permission_mode ??
    (sessionId ? permissionModeBySession[sessionId] : undefined) ??
    'controlled_approval'
  const effectivePermissionMode = useMemo(
    () =>
      resolveEffectivePermissionMode({
        requestedMode: requestedPermissionMode,
        globalCeiling: globalAutonomyCeiling,
        sessionId,
        readOnlyBot: Boolean(!isGroupChat && paneBot?.tool_permissions.kind === 'read_only'),
        sessions,
        archivedSessions,
        snapshots,
        permissionModeBySession,
      }).effectiveMode,
    [
      requestedPermissionMode,
      globalAutonomyCeiling,
      sessionId,
      isGroupChat,
      paneBot,
      sessions,
      archivedSessions,
      snapshots,
      permissionModeBySession,
    ],
  )
  const paneHydrationErrors = sessionId ? hydrationErrorsBySession[sessionId] : undefined
  const backendDisplayName = (backendId: string) =>
    backends.find((b) => b.backend_id === backendId)?.display_name ?? backendId

  return (
    <section
      data-slot="split-chat-pane"
      data-pane-index={paneIndex}
      data-pane-session-id={sessionId ?? ''}
      data-pane-focused={focused ? 'true' : 'false'}
      onMouseDown={onFocus}
      className={[
        'flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-[var(--app-main)]',
        focused ? 'ring-1 ring-inset ring-[var(--accent)]/40' : '',
      ].join(' ')}
    >
      {/* Compact Split Pane Header with StyledSelect Session Switcher */}
      <div
        data-slot="split-pane-header"
        className="@container flex h-9 min-w-0 shrink-0 items-center justify-between gap-2 overflow-hidden border-b border-line-soft bg-page px-3"
      >
        <div className="min-w-0 max-w-[240px] flex-1 overflow-hidden">
          <StyledSelect
            size="xs"
            variant="surface"
            aria-label={t('chat.splitSelectSession')}
            data-split-pane-select={paneIndex}
            value={sessionId ?? ''}
            options={sessionOptions}
            placeholder={t('chat.splitSelectSession')}
            onValueChange={(val) => {
              if (val) onSelectSession(val)
            }}
          />
        </div>
        <div data-slot="split-pane-actions" className="ml-2 flex shrink-0 items-center gap-1">
          {sessionId && (
            <button
              type="button"
              data-split-pane-promote={paneIndex}
              title={t('chat.splitFocusPrimary')}
              aria-label={t('chat.splitFocusPrimary')}
              onClick={() => onPromotePrimary(sessionId)}
              className="hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded-[6px] text-ink-3 hover:bg-hover hover:text-ink"
            >
              <ArrowUpLeft className="size-3.5" />
            </button>
          )}
          <button
            type="button"
            data-split-pane-close={paneIndex}
            title={t('common.close')}
            aria-label={t('common.close')}
            onClick={onClose}
            className="hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded-[6px] text-ink-3 hover:bg-hover hover:text-ink"
          >
            <X className="size-3.5" />
          </button>
        </div>
      </div>

      {/* Real Session Timeline */}
      <div
        data-slot="split-chat-scroll-region"
        className="min-h-0 flex-1 overflow-y-auto px-5 py-5 [overflow-anchor:none]"
        style={{ overflowAnchor: 'none' }}
      >
        {!sessionId ? (
          <div className="flex h-full items-center justify-center text-[12.5px] text-ink-3">
            {t('chat.splitSelectSession')}
          </div>
        ) : entries.length === 0 && !liveTurn ? (
          <div className="flex h-full items-center justify-center text-[12.5px] text-ink-3">
            {t('chat.greetingSubtitle')}
          </div>
        ) : (
          <div className="mx-auto flex w-full max-w-[680px] flex-col">
            <ChatMessageList
              entries={entries}
              liveTurn={liveTurn}
              sessionId={sessionId}
              isGroupChat={Boolean(isGroupChat)}
              bots={bots}
              resolveBotAvatar={(botId, hash) => resolveAvatar('bot', botId, hash)}
              backendDisplayName={backendDisplayName}
              forcedExpandedCalls={{}}
              highlightedCallId={null}
              resolvingToolApprovalId={resolvingToolApprovalId}
              onReply={(seq, author, selectedText, fallbackText) => {
                const excerpt = (selectedText?.trim() || fallbackText?.trim() || '').slice(0, 120)
                setReplyTo(sessionId, {
                  target_session_id: sessionId,
                  target_seq: seq,
                  author_display: author,
                  excerpt,
                })
                onPromotePrimary(sessionId)
              }}
              onOpenFile={
                workspace.kind !== 'unbound'
                  ? (relPath, line) => void openWorkspaceFile(sessionId, workspace.scope_id, relPath, line)
                  : undefined
              }
              effectivePermissionMode={effectivePermissionMode}
              workspaceBound={workspaceBound}
              hydrationErrorsBySeq={paneHydrationErrors}
              onRetryFullTextHydration={(seq) => retryEntryFullTextHydration(sessionId, seq)}
              onResolveApproval={resolveToolApproval}
            />
          </div>
        )}
      </div>
    </section>
  )
}
