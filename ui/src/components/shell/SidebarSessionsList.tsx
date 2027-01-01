// D39-4 Left Sidebar Searchable Session List with 24px Bot/2x2 Group Avatars,
// Protocol-persisted Pin / Archive / Inline Rename (`UpdateSessionMeta`), Instant Session create/badge,
// Include Archived filter (`ListSessions(include_archived)`), and 4-Mode Sort/Group.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import {
  Archive, ArchiveRestore, ArrowUpDown, Check, ChevronDown, ChevronRight,
  Download, Pencil, Pin, PinOff, Search, Square, Trash2, Zap,
} from 'lucide-react'
import type { ActiveRunEntry, SessionSummary } from '@hexagon/protocol-ts'
import { useAppStore, type SessionSortMode } from '@/store'
import { bindingFor, formatBinding } from '@/keymap'
import { buildProjectDisplayNameMap, buildUnifiedProjectItems } from '@/lib/projectsModel'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { Icon } from '@/components/Icon'
import { Input } from '@/components/ui/input'
import { Badge } from '@/components/ui/badge'
import {
  ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuSeparator, ContextMenuTrigger,
} from '@/components/ui/context-menu'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import {
  formatBotDisplayNameForUi,
  isBotOnRealEngine,
  isLegacyOfflineDemoName,
  pickPreferredDefaultBot,
} from '@/stores/streamDeltaCoalescer'
import { BotAvatarWithPresence, type BotPresenceStatus } from '@/components/ui/BotAvatarWithPresence'
import { GroupAvatar } from '@/components/ui/GroupAvatar'
import { DeleteSessionDialog } from './DeleteSessionDialog'
import { SidebarProjectFilterBar } from './SidebarProjectFilterBar'
import { computeDownwardPopoverStyle } from './popoverPosition'

export function SidebarSessionsList() {
  const { t } = useTranslation()
  const activeView = useAppStore((s) => s.activeView)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const sessions = useAppStore((s) => s.sessions)
  const projects = useAppStore((s) => s.projects)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const worktreesByScope = useAppStore((s) => s.worktreesByScope)
  const sidebarProjectFilterScopeId = useAppStore((s) => s.sidebarProjectFilterScopeId)
  const setSidebarProjectFilterScopeId = useAppStore((s) => s.setSidebarProjectFilterScopeId)
  const bots = useAppStore((s) => s.bots)
  const groups = useAppStore((s) => s.groups)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const backends = useAppStore((s) => s.backends)
  const avatarHashes = useMemo(
    () => [...bots.map((b) => b.avatar?.hash), ...groups.map((g) => g.avatar?.hash)],
    [bots, groups],
  )
  const resolveAvatar = useAvatarResolver(avatarHashes)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const sessionSearch = useAppStore((s) => s.sessionSearch)
  const setSessionSearch = useAppStore((s) => s.setSessionSearch)
  const includeArchivedSessions = useAppStore((s) => s.includeArchivedSessions)
  const setIncludeArchivedSessions = useAppStore((s) => s.setIncludeArchivedSessions)
  const selectSession = useAppStore((s) => s.selectSession)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const updateSessionMeta = useAppStore((s) => s.updateSessionMeta)
  const sessionSortMode = useAppStore((s) => s.sessionSortMode)
  const setSessionSortMode = useAppStore((s) => s.setSessionSortMode)
  const pinnedSessionIds = useAppStore((s) => s.pinnedSessionIds)
  const setSearchModalOpen = useAppStore((s) => s.setSearchModalOpen)
  const downloadSessionMarkdown = useAppStore((s) => s.downloadSessionMarkdown)
  const deleteSession = useAppStore((s) => s.deleteSession)
  const activeRuns = useAppStore((s) => s.activeRuns)
  const activeRunsSnapshotAtMs = useAppStore((s) => s.activeRunsSnapshotAtMs)
  const liveTurns = useAppStore((s) => s.liveTurns)
  const jumpToActiveRun = useAppStore((s) => s.jumpToActiveRun)
  const stopActiveRun = useAppStore((s) => s.stopActiveRun)

  const [sortOpen, setSortOpen] = useState(false)
  const [sortPos, setSortPos] = useState<CSSProperties | null>(null)
  const [collapsedSections, setCollapsedSections] = useState<Record<string, boolean>>({})
  const [renamingId, setRenamingId] = useState<string | null>(null)
  const [renameText, setRenameText] = useState('')
  const [deleteTarget, setDeleteTarget] = useState<SessionSummary | null>(null)
  const [confirmStopSessionId, setConfirmStopSessionId] = useState<string | null>(null)
  const [nowMs, setNowMs] = useState(() => Date.now())
  const sortAnchorRef = useRef<HTMLButtonElement | null>(null)
  const sortPopRef = useRef<HTMLDivElement | null>(null)

  const activeRunBySession = useMemo(() => {
    const map = new Map<string, ActiveRunEntry>()
    for (const run of activeRuns) {
      if (!map.has(run.session_id)) map.set(run.session_id, run)
    }
    return map
  }, [activeRuns])

  const isSessionRunning = useCallback(
    (sess: SessionSummary): boolean => {
      if (activeRunsSnapshotAtMs !== null) {
        return (
          activeRunBySession.has(sess.session_id) ||
          (sess.session_id === activeSessionId && Boolean(liveTurns[sess.session_id]))
        )
      }
      return Boolean(sess.is_running) || activeRunBySession.has(sess.session_id)
    },
    [activeRunsSnapshotAtMs, activeRunBySession, activeSessionId, liveTurns],
  )

  useEffect(() => {
    if (activeRuns.length === 0) return
    const timer = setInterval(() => setNowMs(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [activeRuns.length])

  const formatRunElapsed = (startedAtMs: number): string => {
    const secs = Math.max(0, Math.floor((nowMs - startedAtMs) / 1000))
    const mins = Math.floor(secs / 60)
    const rem = secs % 60
    return `${String(mins).padStart(2, '0')}:${String(rem).padStart(2, '0')}`
  }

  useLayoutEffect(() => {
    if (!sortOpen) return
    const update = () => setSortPos(computeDownwardPopoverStyle(sortAnchorRef.current, 224, true))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [sortOpen])

  useEffect(() => {
    if (!sortOpen) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setSortOpen(false)
    }
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node
      if (sortAnchorRef.current?.contains(target) || sortPopRef.current?.contains(target)) return
      setSortOpen(false)
    }
    window.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [sortOpen])

  const unifiedProjects = useMemo(
    () => buildUnifiedProjectItems(projects, boundWorkspaces, sessions, worktreesByScope, t('chat.workspaceBoundLabel')),
    [projects, boundWorkspaces, sessions, worktreesByScope, t],
  )
  const projectDisplayNameByScope = useMemo(
    () => buildProjectDisplayNameMap(unifiedProjects, projects, t('chat.workspaceBoundLabel')),
    [unifiedProjects, projects, t],
  )
  const activeProjectFilter = useMemo(
    () => (sidebarProjectFilterScopeId ? unifiedProjects.find((p) => p.scopeId === sidebarProjectFilterScopeId) ?? null : null),
    [sidebarProjectFilterScopeId, unifiedProjects],
  )

  const filteredSessions = useMemo(() => {
    const q = sessionSearch.trim().toLowerCase()
    const baseVisible = includeArchivedSessions ? sessions : sessions.filter((s) => !s.archived)
    const visible = activeProjectFilter
      ? baseVisible.filter((s) => s.workspace.kind !== 'unbound' && s.workspace.scope_id === activeProjectFilter.scopeId)
      : baseVisible
    if (!q) return visible
    return visible.filter((s) => {
      const ws =
        s.workspace.kind !== 'unbound'
          ? (projectDisplayNameByScope.get(s.workspace.scope_id) ?? readableWorkspaceName(s.workspace, t('chat.workspaceBoundLabel'))).toLowerCase()
          : ''
      return s.title.toLowerCase().includes(q) || ws.includes(q)
    })
  }, [sessions, sessionSearch, includeArchivedSessions, activeProjectFilter, projectDisplayNameByScope, t])

  const pinnedSet = useMemo(() => {
    const set = new Set<string>(pinnedSessionIds)
    for (const s of sessions) {
      if (s.pinned) set.add(s.session_id)
    }
    return set
  }, [pinnedSessionIds, sessions])

  const sortPinnedRecent = useCallback(
    (items: SessionSummary[]) =>
      [...items].sort((a, b) => {
        const pa = Boolean(a.pinned) || pinnedSet.has(a.session_id)
        const pb = Boolean(b.pinned) || pinnedSet.has(b.session_id)
        if (pa !== pb) return pa ? -1 : 1
        return b.updated_at_ms - a.updated_at_ms
      }),
    [pinnedSet],
  )

  const sections = useMemo(() => {
    const list = filteredSessions
    if (sessionSortMode === 'recent') {
      const pinned = sortPinnedRecent(list.filter((s) => Boolean(s.pinned) || pinnedSet.has(s.session_id)))
      const rest = sortPinnedRecent(list.filter((s) => !s.pinned && !pinnedSet.has(s.session_id)))
      const out: { key: string; label: string; items: SessionSummary[]; collapsible: boolean }[] = []
      if (pinned.length > 0) out.push({ key: 'recent:pinned', label: t('sessions.groupPinned'), items: pinned, collapsible: true })
      if (rest.length > 0) out.push({ key: 'recent:all', label: t('sessions.groupRecent'), items: rest, collapsible: false })
      return out
    }
    if (sessionSortMode === 'category') {
      const active: SessionSummary[] = []
      const groupChats: SessionSummary[] = []
      const singleBot: SessionSummary[] = []
      const instant: SessionSummary[] = []
      for (const s of list) {
        if (isSessionRunning(s)) active.push(s)
        else if (s.is_instant) instant.push(s)
        else if (s.target.kind === 'group_chat') groupChats.push(s)
        else if (s.workspace.kind === 'unbound') instant.push(s)
        else singleBot.push(s)
      }
      return [
        { key: 'cat:active', label: t('sessions.catActive'), items: sortPinnedRecent(active), collapsible: true },
        { key: 'cat:group', label: t('sessions.catGroup'), items: sortPinnedRecent(groupChats), collapsible: true },
        { key: 'cat:single', label: t('sessions.catSingle'), items: sortPinnedRecent(singleBot), collapsible: true },
        { key: 'cat:instant', label: t('sessions.catInstant'), items: sortPinnedRecent(instant), collapsible: true },
      ].filter((g) => g.items.length > 0)
    }
    if (sessionSortMode === 'project') {
      const buckets = new Map<string, { key: string; label: string; items: SessionSummary[]; collapsible: boolean }>()
      for (const s of list) {
        const wsKey = s.workspace.kind !== 'unbound' ? s.workspace.scope_id : '__unbound__'
        const wsLabel =
          s.workspace.kind !== 'unbound'
            ? (projectDisplayNameByScope.get(s.workspace.scope_id) ??
              readableWorkspaceName(s.workspace, t('chat.workspaceBoundLabel')))
            : t('sessions.unboundProject')
        const existing = buckets.get(wsKey) ?? { key: `proj:${wsKey}`, label: wsLabel, items: [], collapsible: true }
        existing.items.push(s)
        buckets.set(wsKey, existing)
      }
      return [...buckets.values()].map((b) => ({ ...b, items: sortPinnedRecent(b.items) }))
    }
    const running = sortPinnedRecent(list.filter((s) => isSessionRunning(s)))
    const pinned = sortPinnedRecent(
      list.filter((s) => !isSessionRunning(s) && (Boolean(s.pinned) || pinnedSet.has(s.session_id))),
    )
    const idle = sortPinnedRecent(
      list.filter((s) => !isSessionRunning(s) && !s.pinned && !pinnedSet.has(s.session_id)),
    )
    return [
      { key: 'st:running', label: t('sessions.statusRunning'), items: running, collapsible: true },
      { key: 'st:pinned', label: t('sessions.groupPinned'), items: pinned, collapsible: true },
      { key: 'st:idle', label: t('sessions.statusIdle'), items: idle, collapsible: true },
    ].filter((g) => g.items.length > 0)
  }, [filteredSessions, sessionSortMode, pinnedSet, sortPinnedRecent, projectDisplayNameByScope, isSessionRunning, t])

  const commitRename = async (sessionId: string) => {
    const trimmed = renameText.trim()
    setRenamingId(null)
    if (!trimmed) return
    await updateSessionMeta(sessionId, { title: trimmed })
  }

  const renderSessionAvatar = (sess: SessionSummary) => {
    const running = isSessionRunning(sess)
    if (sess.target.kind === 'group_chat') {
      const targetGroupId = sess.target.group_id
      const grp = groups.find((g) => g.group_id === targetGroupId)
      const members = (grp?.member_bot_ids ?? [])
        .map((bid) => bots.find((b) => b.bot_id === bid))
        .filter((b): b is NonNullable<typeof b> => Boolean(b))
        .map((b) => ({
          id: b.bot_id,
          name: b.display_name,
          colorToken: b.color_token,
          customAvatar: resolveAvatar('bot', b.bot_id, b.avatar?.hash),
          status: (running ? 'working' : 'idle') as BotPresenceStatus,
        }))
      return (
        <GroupAvatar
          name={grp?.display_name ?? sess.title}
          members={members}
          customAvatar={resolveAvatar('group', grp?.group_id, grp?.avatar?.hash)}
          variant="list"
          cutoutBg="page"
          isStreaming={running}
        />
      )
    }
    const bot = bots.find((b) => b.bot_id === (sess.target.kind === 'direct_bot' ? sess.target.bot_id : ''))
    const displayBotName = bot
      ? formatBotDisplayNameForUi(bot, fallbackChains, backends, 'Hexagon')
      : sess.title
    return (
      <BotAvatarWithPresence
        id={bot?.bot_id ?? sess.session_id}
        name={displayBotName}
        colorToken={bot?.color_token}
        customAvatar={resolveAvatar('bot', bot?.bot_id, bot?.avatar?.hash)}
        status={running ? 'working' : 'idle'}
        variant="list"
        cutoutBg="page"
      />
    )
  }

  return (
    <div className="mt-3 flex min-h-0 flex-1 flex-col border-t border-line-soft pt-2.5">
      <div data-slot="sidebar-search-row" className="flex items-center gap-1 px-2 pb-2">
        <div className="min-w-0 flex-1">
          <Input
            data-sidebar-search-input
            value={sessionSearch}
            onChange={(e) => setSessionSearch(e.target.value)}
            placeholder={t('sidebar.searchSessionsPlaceholder')}
            aria-label={t('sidebar.searchSessions')}
            leading={<Icon name="search" size={13} className="text-ink-3" />}
            className="h-7 gap-1.5 px-2 text-[12px] [&_svg]:size-3.5"
          />
        </div>
        <div data-slot="sidebar-search-actions" className="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            data-global-search-trigger
            aria-label={t('search.title')}
            title={`${t('search.title')} · ${formatBinding(bindingFor('searchHistory'))}`}
            onClick={() => setSearchModalOpen(true)}
            className="hx-focus inline-flex size-6 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-sm)] text-ink-2 transition-colors hover:bg-hover hover:text-ink"
          >
            <Search className="size-3.5" />
          </button>
          <button
            type="button"
            data-create-instant-session-btn
            aria-label={t('sessions.newInstant')}
            title={t('sessions.newInstant')}
            onClick={() => void createNewSession(undefined, { kind: 'unbound' }, t('sessions.instantTitle'), { isInstant: true })}
            className="hx-focus inline-flex size-6 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-sm)] text-ink-2 transition-colors hover:bg-hover hover:text-ink"
          >
            <Zap className="size-3.5" />
          </button>
          <button
            ref={sortAnchorRef}
            type="button"
            data-session-sort-trigger
            aria-label={t('sessions.sortLabel')}
            title={t('sessions.sortLabel')}
            onClick={() => setSortOpen((v) => !v)}
            className={[
              'hx-focus inline-flex size-6 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-sm)] text-ink-2 transition-colors',
              sortOpen || sessionSortMode !== 'recent' || includeArchivedSessions
                ? 'bg-hover-2 text-ink'
                : 'hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            <ArrowUpDown className="size-3.5" />
          </button>
        </div>
      </div>

      {activeProjectFilter && (
        <SidebarProjectFilterBar
          project={activeProjectFilter}
          onNewChat={() => {
            const botId =
              activeProjectFilter.defaultBotId ??
              pickPreferredDefaultBot(bots, fallbackChains, backends)?.bot_id ??
              bots[0]?.bot_id ??
              'bot-architect'
            void createNewSession({ kind: 'direct_bot', bot_id: botId }, activeProjectFilter.workspace)
            setActiveView('chat')
          }}
          onClear={() => setSidebarProjectFilterScopeId(null)}
        />
      )}

      <div role="listbox" aria-label={t('palette.groupSessions')} className="flex-1 overflow-y-auto px-2 pb-2">
        {filteredSessions.length === 0 ? (
          <div className="px-2 py-4 text-center text-[12px] text-ink-3">
            {sessions.length === 0 ? t('sidebar.sessionsEmpty') : t('sidebar.sessionsNoMatch')}
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            {sections.map((sec) => {
              const isCollapsed = Boolean(collapsedSections[sec.key])
              return (
                <div key={sec.key} data-session-section={sec.key}>
                  {(sections.length > 1 || sec.collapsible) && (
                    <button
                      type="button"
                      onClick={() =>
                        sec.collapsible && setCollapsedSections((prev) => ({ ...prev, [sec.key]: !prev[sec.key] }))
                      }
                      className="mb-0.5 flex w-full cursor-pointer items-center justify-between px-1.5 py-0.5 text-[10.5px] font-medium text-ink-3 hover:text-ink-2"
                    >
                      <span className="flex items-center gap-1 truncate">
                        {sec.collapsible &&
                          (isCollapsed ? <ChevronRight className="size-3" /> : <ChevronDown className="size-3" />)}
                        <span className="truncate">{sec.label}</span>
                      </span>
                      <span className="font-mono text-[10px] tabular-nums">{sec.items.length}</span>
                    </button>
                  )}
                  {!isCollapsed && (
                    <div className="flex flex-col gap-0.5">
                      {sec.items.map((sess) => {
                        const selected = activeSessionId === sess.session_id && activeView === 'chat'
                        const isPinned = Boolean(sess.pinned) || pinnedSet.has(sess.session_id)
                        const isArchived = Boolean(sess.archived)
                        const isRenaming = renamingId === sess.session_id
                        const activeRun = activeRunBySession.get(sess.session_id) ?? null
                        const isRunning = isSessionRunning(sess)
                        const confirmingStop = confirmStopSessionId === sess.session_id && Boolean(activeRun)
                        const runToolLabel = activeRun
                          ? activeRun.phase === 'waiting_approval'
                            ? t('activeRuns.phase.waiting_approval')
                            : (activeRun.current_tool_name ?? t(`activeRuns.phase.${activeRun.phase}`))
                          : null
                        return (
                          <ContextMenu key={sess.session_id}>
                            <ContextMenuTrigger asChild>
                              <div
                                data-session-archived={isArchived ? 'true' : undefined}
                                data-session-instant={sess.is_instant ? 'true' : undefined}
                                className={[
                                  'group/row relative flex items-center gap-1.5 rounded-[var(--r-sm)] px-2 py-1.5 transition-colors',
                                  selected ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                                  isArchived ? 'opacity-65' : '',
                                ].join(' ')}
                              >
                                {isRenaming ? (
                                  <div className="flex min-w-0 flex-1 items-center gap-1">
                                    <Input
                                      autoFocus
                                      value={renameText}
                                      onChange={(e) => setRenameText(e.target.value)}
                                      data-rename-session-input={sess.session_id}
                                      onKeyDown={(e) => {
                                        if (e.key === 'Enter') {
                                          e.preventDefault()
                                          void commitRename(sess.session_id)
                                        } else if (e.key === 'Escape') {
                                          setRenamingId(null)
                                        }
                                      }}
                                      onBlur={() => void commitRename(sess.session_id)}
                                      className="h-6 text-[12px]"
                                    />
                                  </div>
                                ) : (
                                  <button
                                    type="button"
                                    role="option"
                                    aria-selected={selected}
                                    data-session-item={sess.session_id}
                                    onClick={() => {
                                      setConfirmStopSessionId(null)
                                      if (activeRun) {
                                        void jumpToActiveRun(activeRun)
                                      } else {
                                        setActiveView('chat')
                                        void selectSession(sess.session_id)
                                      }
                                    }}
                                    className="hx-focus flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left"
                                  >
                                    {renderSessionAvatar(sess)}
                                    <div className="min-w-0 flex-1">
                                      <div className="flex items-center gap-1">
                                        {(() => {
                                          const target = sess.target
                                          const displayTitle =
                                            target.kind === 'direct_bot' &&
                                            isLegacyOfflineDemoName(sess.title) &&
                                            (() => {
                                              const b = bots.find((x) => x.bot_id === target.bot_id)
                                              return Boolean(b && isBotOnRealEngine(b, fallbackChains, backends))
                                            })()
                                              ? t('sidebar.newChat')
                                              : sess.title
                                          return (
                                            <span
                                              className="min-w-0 flex-1 truncate text-[12.5px] font-medium"
                                              title={displayTitle}
                                            >
                                              {displayTitle}
                                            </span>
                                          )
                                        })()}
                                        {sess.is_instant && (
                                          <Badge variant="neutral" data-session-instant-badge={sess.session_id}>
                                            {t('sessions.instantBadge')}
                                          </Badge>
                                        )}
                                        {sess.active_cua_state === 'running_background' && (
                                          <span title={t('sidebar.cuaActive')} className="text-accent-ink">
                                            <Icon name="computer" size={11} />
                                          </span>
                                        )}
                                      </div>
                                      {activeRun && runToolLabel ? (
                                        <div
                                          data-sidebar-active-run={sess.session_id}
                                          className="flex min-w-0 items-center gap-1.5 font-mono text-[11px] text-ink-3"
                                          title={`${runToolLabel} · ${formatRunElapsed(activeRun.started_at_ms)}`}
                                        >
                                          <span aria-hidden="true" className="size-1.5 shrink-0 animate-hx-pulse rounded-full bg-accent-strong" />
                                          <span className="min-w-0 truncate">{runToolLabel}</span>
                                          <span aria-hidden="true">·</span>
                                          <span className="shrink-0 tabular-nums">{formatRunElapsed(activeRun.started_at_ms)}</span>
                                        </div>
                                      ) : sess.workspace.kind !== 'unbound' ? (
                                        <div
                                          className="flex items-center gap-1 text-[10.5px] text-ink-3"
                                          title={readableWorkspaceName(sess.workspace, t('chat.workspaceBoundLabel'))}
                                        >
                                          <Icon name="folder" size={10} />
                                          <span className="truncate font-mono" data-sidebar-workspace-name>
                                            {readableWorkspaceName(sess.workspace, t('chat.workspaceBoundLabel'))}
                                          </span>
                                        </div>
                                      ) : null}
                                    </div>
                                  </button>
                                )}
                                {!isRenaming && (
                                  <>
                                    {isPinned && !confirmingStop && (
                                      <Pin
                                        aria-hidden="true"
                                        data-session-pinned-indicator={sess.session_id}
                                        className="size-3 shrink-0 text-ink-3 transition-opacity group-focus-within/row:opacity-0 group-hover/row:opacity-0"
                                      />
                                    )}
                                    <div
                                      data-sidebar-session-actions={sess.session_id}
                                      className={[
                                        'absolute inset-y-0.5 right-1 z-10 flex items-center gap-0.5 rounded-[var(--r-xs)] pl-1.5 transition-opacity',
                                        selected ? 'bg-hover-2' : 'bg-hover',
                                        confirmingStop
                                          ? 'pointer-events-auto opacity-100'
                                          : 'pointer-events-none opacity-0 group-focus-within/row:pointer-events-auto group-focus-within/row:opacity-100 group-hover/row:pointer-events-auto group-hover/row:opacity-100',
                                      ].join(' ')}
                                    >
                                      {activeRun && (
                                        <button
                                          type="button"
                                          data-sidebar-stop-run-btn={sess.session_id}
                                          data-confirming={confirmingStop ? 'true' : 'false'}
                                          aria-label={confirmingStop ? t('activeRuns.confirmStopAria') : t('activeRuns.cancelRun')}
                                          title={confirmingStop ? t('activeRuns.confirmStopAria') : t('activeRuns.cancelRun')}
                                          onClick={(e) => {
                                            e.stopPropagation()
                                            if (confirmingStop) {
                                              setConfirmStopSessionId(null)
                                              void stopActiveRun(sess.session_id)
                                            } else {
                                              setConfirmStopSessionId(sess.session_id)
                                            }
                                          }}
                                          onBlur={() => {
                                            if (confirmingStop) setConfirmStopSessionId(null)
                                          }}
                                          className={[
                                            'hx-focus inline-flex h-[22px] cursor-pointer items-center justify-center rounded-[6px] transition-all',
                                            confirmingStop
                                              ? 'bg-red-tint px-1.5 text-[10.5px] font-medium text-red-ink ring-1 ring-line-soft'
                                              : 'w-[22px] text-ink-2 hover:bg-hover-2 hover:text-ink',
                                          ].join(' ')}
                                        >
                                          {confirmingStop ? (
                                            <span>{t('activeRuns.confirmStopShort')}</span>
                                          ) : (
                                            <Square className="size-2.5 fill-current" />
                                          )}
                                        </button>
                                      )}
                                      <button
                                        type="button"
                                        data-rename-session-btn={sess.session_id}
                                        aria-label={t('sessions.rename')}
                                        title={t('sessions.rename')}
                                        onClick={(e) => {
                                          e.stopPropagation()
                                          setRenamingId(sess.session_id)
                                          setRenameText(sess.title)
                                        }}
                                        className="cursor-pointer rounded p-1 text-ink-3 transition-colors hover:bg-hover-2 hover:text-ink"
                                      >
                                        <Pencil className="size-3" />
                                      </button>
                                      <button
                                        type="button"
                                        data-archive-session-btn={sess.session_id}
                                        aria-label={isArchived ? t('sessions.unarchive') : t('sessions.archive')}
                                        title={isArchived ? t('sessions.unarchive') : t('sessions.archive')}
                                        onClick={(e) => {
                                          e.stopPropagation()
                                          void updateSessionMeta(sess.session_id, { archived: !isArchived })
                                        }}
                                        className="cursor-pointer rounded p-1 text-ink-3 transition-colors hover:bg-hover-2 hover:text-ink"
                                      >
                                        {isArchived ? <ArchiveRestore className="size-3" /> : <Archive className="size-3" />}
                                      </button>
                                      <button
                                        type="button"
                                        data-pin-session-btn={sess.session_id}
                                        aria-label={isPinned ? t('sessions.unpin') : t('sessions.pin')}
                                        title={isPinned ? t('sessions.unpin') : t('sessions.pin')}
                                        onClick={(e) => {
                                          e.stopPropagation()
                                          void updateSessionMeta(sess.session_id, { pinned: !isPinned })
                                        }}
                                        className={[
                                          'shrink-0 cursor-pointer rounded p-1 transition-colors hover:bg-hover-2 hover:text-ink',
                                          isPinned ? 'text-ink-2' : 'text-ink-3',
                                        ].join(' ')}
                                      >
                                        {isPinned ? <PinOff className="size-3" /> : <Pin className="size-3" />}
                                      </button>
                                      <button
                                        type="button"
                                        data-delete-session-btn={sess.session_id}
                                        disabled={isRunning}
                                        aria-label={t('sessions.deletePermanently')}
                                        title={t('sessions.deletePermanently')}
                                        onClick={(e) => {
                                          e.stopPropagation()
                                          setDeleteTarget(sess)
                                        }}
                                        className="cursor-pointer rounded p-1 text-red-ink transition-colors hover:bg-hover-2 disabled:cursor-default disabled:opacity-30"
                                      >
                                        <Trash2 className="size-3" />
                                      </button>
                                    </div>
                                  </>
                                )}
                              </div>
                            </ContextMenuTrigger>
                            <ContextMenuContent data-session-context-menu={sess.session_id} className="z-[90] bg-surface">
                              <ContextMenuItem
                                data-session-ctx-rename={sess.session_id}
                                icon={<Pencil className="size-3.5 text-ink-3" />}
                                onSelect={() => {
                                  setRenamingId(sess.session_id)
                                  setRenameText(sess.title)
                                }}
                              >
                                {t('sessions.rename')}
                              </ContextMenuItem>
                              <ContextMenuItem
                                data-session-ctx-pin={sess.session_id}
                                icon={isPinned ? <PinOff className="size-3.5 text-ink-3" /> : <Pin className="size-3.5 text-ink-3" />}
                                onSelect={() => void updateSessionMeta(sess.session_id, { pinned: !isPinned })}
                              >
                                {isPinned ? t('sessions.unpin') : t('sessions.pin')}
                              </ContextMenuItem>
                              <ContextMenuItem
                                data-session-ctx-archive={sess.session_id}
                                icon={isArchived ? <ArchiveRestore className="size-3.5 text-ink-3" /> : <Archive className="size-3.5 text-ink-3" />}
                                onSelect={() => void updateSessionMeta(sess.session_id, { archived: !isArchived })}
                              >
                                {isArchived ? t('sessions.unarchive') : t('sessions.archive')}
                              </ContextMenuItem>
                              <ContextMenuItem
                                data-session-ctx-export={sess.session_id}
                                icon={<Download className="size-3.5 text-ink-3" />}
                                onSelect={() => void downloadSessionMarkdown(sess.session_id)}
                              >
                                {t('sessions.exportMarkdown')}
                              </ContextMenuItem>
                              <ContextMenuSeparator />
                              <ContextMenuItem
                                data-session-ctx-delete={sess.session_id}
                                disabled={isRunning}
                                icon={<Trash2 className="size-3.5 text-red-ink" />}
                                className="text-red-ink"
                                onSelect={() => setDeleteTarget(sess)}
                              >
                                {t('sessions.deletePermanently')}
                              </ContextMenuItem>
                            </ContextMenuContent>
                          </ContextMenu>
                        )
                      })}
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        )}
      </div>

      {sortOpen &&
        sortPos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={sortPopRef}
            style={sortPos}
            role="menu"
            data-slot="session-sort-menu"
            className="hx-reveal z-[75] rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="px-2 py-1 text-[10.5px] font-semibold text-ink-3">{t('sessions.sortLabel')}</div>
            {(
              [
                { mode: 'recent', labelKey: 'sessions.sortRecent' },
                { mode: 'category', labelKey: 'sessions.sortCategory' },
                { mode: 'project', labelKey: 'sessions.sortProject' },
                { mode: 'status', labelKey: 'sessions.sortStatus' },
              ] as { mode: SessionSortMode; labelKey: string }[]
            ).map((opt) => (
              <button
                key={opt.mode}
                type="button"
                role="menuitemradio"
                aria-checked={sessionSortMode === opt.mode}
                data-sort-option={opt.mode}
                onClick={() => {
                  setSessionSortMode(opt.mode)
                  setSortOpen(false)
                }}
                className={[
                  'flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2 py-1.5 text-[12px]',
                  sessionSortMode === opt.mode
                    ? 'bg-hover-2 font-medium text-ink'
                    : 'text-ink-2 hover:bg-hover hover:text-ink',
                ].join(' ')}
              >
                <span>{t(opt.labelKey)}</span>
                {sessionSortMode === opt.mode && <Check className="size-3.5 text-accent-ink" />}
              </button>
            ))}
            <div className="my-1 border-t border-line-soft" />
            <button
              type="button"
              role="menuitemcheckbox"
              aria-checked={includeArchivedSessions}
              data-include-archived-toggle
              onClick={() => {
                void setIncludeArchivedSessions(!includeArchivedSessions)
                setSortOpen(false)
              }}
              className="flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2 py-1.5 text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
            >
              <span>{t('sessions.includeArchived')}</span>
              {includeArchivedSessions && <Check className="size-3.5 text-accent-ink" />}
            </button>
          </div>,
          document.body,
        )}
      <DeleteSessionDialog
        session={deleteTarget}
        onClose={() => setDeleteTarget(null)}
        onConfirmDelete={(sid) => deleteSession(sid)}
      />
    </div>
  )
}
