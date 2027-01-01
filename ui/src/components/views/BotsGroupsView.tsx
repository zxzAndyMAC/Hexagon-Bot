// View 2: Bots & Groups Workspace (P0-4 decomposed coordinator, <= 550 lines).
// - Persistent top AI Describe-to-Assemble Bar (`ComposeAssembleBar`)
// - Left 260px Groups/Bots master list (inline rename, context menu & hover delete w/ 5s Undo)
// - Right detail panel: Bot Detail uses 5 horizontal Segmented tabs
//   (`soul` | `chain` | `capabilities` | `lookaround` | `memory`) to eliminate vertical stacking.
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  MEMORY_UNDO_WINDOW_MS,
  type Bot,
  type BotId,
  type Group,
  type GroupId,
  type GroupTask,
  type GroupTaskStatus,
  type WorkspaceScope,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { stripLeadingEmoji } from '@/lib/grapheme'
import { EMPTY_GROUP_TASK_IDS } from '@/stores/groupTasksSlice'
import { toastOk, toastUndo } from '@/toast'
import { customAvatarKey } from '@/lib/customAvatars'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { Icon } from '@/components/Icon'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Dot } from '@/components/ui/dot'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Empty } from '@/components/ui/empty'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { GroupAvatar } from '@/components/ui/GroupAvatar'
import { AvatarSetupDialog } from '@/components/ui/AvatarSetupDialog'
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuTrigger,
} from '@/components/ui/context-menu'
import { ComposeAssembleBar } from '@/components/bots/ComposeAssembleBar'
import { BotIdentitySoulTab } from '@/components/bots/BotIdentitySoulTab'
import { BotEngineChainTab } from '@/components/bots/BotEngineChainTab'
import { BotCapabilitiesTab } from '@/components/bots/BotCapabilitiesTab'
import { BotPatrolAutomationTab } from '@/components/bots/BotPatrolAutomationTab'
import { BotMemoryTab } from '@/components/bots/BotMemoryTab'
import { GroupDetailPanel } from '@/components/bots/GroupDetailPanel'
import { GroupTaskCloseGuardDialog } from './GroupTaskCloseGuardDialog'

type BotDetailTab = 'soul' | 'chain' | 'capabilities' | 'lookaround' | 'memory'
type GroupTaskFilter = 'all' | GroupTaskStatus

const GROUP_TASK_FILTERS: readonly GroupTaskFilter[] = [
  'all',
  'planned',
  'in_progress',
  'waiting',
  'needs_you',
  'done',
  'cancelled',
]

function groupTaskStatusDotTone(status: GroupTaskStatus): 'on' | 'warn' | 'err' | 'off' | 'info' {
  switch (status) {
    case 'in_progress':
      return 'info'
    case 'waiting':
      return 'warn'
    case 'needs_you':
      return 'err'
    case 'done':
      return 'on'
    case 'planned':
    case 'cancelled':
    default:
      return 'off'
  }
}

export function BotsGroupsView() {
  const { t } = useTranslation()
  const bots = useAppStore((s) => s.bots)
  const groups = useAppStore((s) => s.groups)
  const snapshots = useAppStore((s) => s.snapshots)
  const sessions = useAppStore((s) => s.sessions)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const projects = useAppStore((s) => s.projects)

  const selectedBotId = useAppStore((s) => s.selectedBotId)
  const selectedGroupId = useAppStore((s) => s.selectedGroupId)
  const selectBot = useAppStore((s) => s.selectBot)
  const selectGroup = useAppStore((s) => s.selectGroup)

  const renameBot = useAppStore((s) => s.renameBot)
  const deleteBot = useAppStore((s) => s.deleteBot)
  const restoreBot = useAppStore((s) => s.restoreBot)
  const renameGroup = useAppStore((s) => s.renameGroup)
  const deleteGroup = useAppStore((s) => s.deleteGroup)
  const restoreGroup = useAppStore((s) => s.restoreGroup)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const setCustomAvatar = useAppStore((s) => s.setCustomAvatar)
  const groupTasksById = useAppStore((s) => s.groupTasksById)
  const selectedGroupTaskIds = useAppStore((s) =>
    s.selectedGroupId ? s.groupTaskIdsByGroup[s.selectedGroupId] ?? EMPTY_GROUP_TASK_IDS : EMPTY_GROUP_TASK_IDS,
  )
  const listGroupTasks = useAppStore((s) => s.listGroupTasks)
  const updateGroupTask = useAppStore((s) => s.updateGroupTask)
  const groupTaskCloseGuard = useAppStore((s) => s.groupTaskCloseGuard)
  const groupTaskForceCloseBusy = useAppStore((s) => s.groupTaskForceCloseBusy)
  const groupTaskCloseGuardError = useAppStore((s) => s.groupTaskCloseGuardError)
  const forceCloseGroupTask = useAppStore((s) => s.forceCloseGroupTask)
  const dismissGroupTaskCloseGuard = useAppStore((s) => s.dismissGroupTaskCloseGuard)

  const avatarHashes = useMemo(
    () => [...bots.map((b) => b.avatar?.hash), ...groups.map((g) => g.avatar?.hash)],
    [bots, groups],
  )
  const resolveAvatar = useAvatarResolver(avatarHashes)

  const [activeBotTab, setActiveBotTab] = useState<BotDetailTab>('soul')
  const [taskStatusFilter, setTaskStatusFilter] = useState<GroupTaskFilter>('all')
  const [renamingTarget, setRenamingTarget] = useState<
    { kind: 'bot'; id: BotId } | { kind: 'group'; id: GroupId } | null
  >(null)
  const [renameDraft, setRenameDraft] = useState('')
  const [avatarDialogTarget, setAvatarDialogTarget] = useState<
    | { mode: 'bot'; entityId: string; entityName: string; colorToken?: string }
    | { mode: 'group'; entityId: string; entityName: string }
    | null
  >(null)

  const selectedBot = bots.find((b) => b.bot_id === selectedBotId) ?? null
  const selectedGroup = groups.find((g) => g.group_id === selectedGroupId) ?? null

  useEffect(() => {
    if (selectedGroupId) {
      void listGroupTasks(selectedGroupId, { includeClosed: true })
    }
  }, [selectedGroupId, listGroupTasks])

  const selectedGroupTasks = useMemo(
    () =>
      selectedGroupTaskIds
        .map((id) => groupTasksById[id])
        .filter((tk): tk is GroupTask => Boolean(tk)),
    [selectedGroupTaskIds, groupTasksById],
  )

  const filteredGroupTasks = useMemo(
    () =>
      taskStatusFilter === 'all'
        ? selectedGroupTasks
        : selectedGroupTasks.filter((tk) => tk.status === taskStatusFilter),
    [selectedGroupTasks, taskStatusFilter],
  )

  const activeWorkspaceScope = useMemo(() => {
    if (!activeSessionId) return null
    const ws =
      snapshots[activeSessionId]?.summary.workspace ??
      sessions.find((s) => s.session_id === activeSessionId)?.workspace
    return ws && ws.kind !== 'unbound' ? ws : null
  }, [activeSessionId, snapshots, sessions])

  const resolveBotStartWorkspace = (bot: Bot): WorkspaceScope => {
    const scopeId = bot.default_workspace_id
    if (!scopeId) return { kind: 'unbound' }
    const bound = boundWorkspaces.find((w) => w.scope_id === scopeId)
    if (bound) return bound
    const projWs = projects.find(
      (p) => !p.archived && p.workspace.kind !== 'unbound' && p.workspace.scope_id === scopeId,
    )?.workspace
    return projWs ?? { kind: 'unbound' }
  }

  const startRename = (
    target: { kind: 'bot'; id: BotId } | { kind: 'group'; id: GroupId },
    currentName: string,
  ) => {
    setRenamingTarget(target)
    setRenameDraft(currentName)
  }

  const commitRename = async () => {
    if (!renamingTarget) return
    const trimmed = renameDraft.trim()
    const target = renamingTarget
    setRenamingTarget(null)
    if (!trimmed) return
    const ok =
      target.kind === 'bot' ? await renameBot(target.id, trimmed) : await renameGroup(target.id, trimmed)
    if (ok) toastOk(t('common.saved'))
  }

  const handleDeleteBot = async (bot: Bot) => {
    const deleted = await deleteBot(bot.bot_id)
    if (!deleted) return
    toastUndo(
      t('bots.botDeletedToast', { name: deleted.display_name }),
      t('common.undo'),
      async () => {
        const restored = await restoreBot(deleted)
        if (restored) toastOk(t('bots.botRestoredToast', { name: restored.display_name }))
      },
      MEMORY_UNDO_WINDOW_MS,
    )
  }

  const handleDeleteGroup = async (group: Group) => {
    const deleted = await deleteGroup(group.group_id)
    if (!deleted) return
    toastUndo(
      t('bots.groupDeletedToast', { name: deleted.display_name }),
      t('common.undo'),
      async () => {
        const restored = await restoreGroup(deleted)
        if (restored) toastOk(t('bots.groupRestoredToast', { name: restored.display_name }))
      },
      MEMORY_UNDO_WINDOW_MS,
    )
  }

  return (
    <div data-slot="bots-groups-view" className="flex h-full flex-col overflow-hidden">
      <ComposeAssembleBar />

      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Left Master List (260px) */}
        <aside className="flex w-[260px] shrink-0 flex-col overflow-y-auto border-r border-line bg-page p-3">
          <div className="mb-1.5 px-2 text-[11.5px] font-medium text-ink-3">
            {t('bots.sectionGroups')} ({groups.length})
          </div>
          <div className="mb-4 flex flex-col gap-0.5">
            {groups.map((g) => {
              const active = selectedGroupId === g.group_id
              const isRenaming = renamingTarget?.kind === 'group' && renamingTarget.id === g.group_id
              if (isRenaming) {
                return (
                  <div key={g.group_id} className="flex items-center gap-1 px-1 py-0.5">
                    <Input
                      autoFocus
                      data-inline-rename-input
                      aria-label={t('bots.renameLabel')}
                      value={renameDraft}
                      onChange={(e) => setRenameDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') {
                          e.preventDefault()
                          void commitRename()
                        } else if (e.key === 'Escape') {
                          e.preventDefault()
                          setRenamingTarget(null)
                        }
                      }}
                      onBlur={() => void commitRename()}
                      className="h-8 text-[12.5px]"
                    />
                  </div>
                )
              }
              return (
                <ContextMenu key={g.group_id}>
                  <ContextMenuTrigger asChild>
                    <div
                      className={[
                        'group/row flex h-9 items-center gap-1 rounded-[var(--r-sm)] pr-1 transition-colors',
                        active ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                      ].join(' ')}
                    >
                      <button
                        type="button"
                        data-group-item={g.group_id}
                        onClick={() => selectGroup(g.group_id)}
                        className={[
                          'hx-focus flex h-full min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 text-left text-[13px]',
                          active ? 'font-medium text-ink' : '',
                        ].join(' ')}
                      >
                        <GroupAvatar
                          name={g.display_name}
                          members={g.member_bot_ids
                            .map((id) => bots.find((b) => b.bot_id === id))
                            .filter((b): b is Bot => Boolean(b))
                            .map((m) => ({
                              id: m.bot_id,
                              name: m.display_name,
                              colorToken: m.color_token,
                              customAvatar: resolveAvatar('bot', m.bot_id, m.avatar?.hash),
                            }))}
                          customAvatar={resolveAvatar('group', g.group_id, g.avatar?.hash)}
                          variant="list"
                          cutoutBg="page"
                        />
                        <span className="min-w-0 flex-1 truncate">{g.display_name}</span>
                        <span className="font-mono text-[11px] text-ink-3 group-hover/row:hidden group-focus-within/row:hidden">
                          {g.member_bot_ids.length}
                        </span>
                      </button>
                      <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity duration-150 group-hover/row:opacity-100 group-focus-within/row:opacity-100">
                        <IconButton
                          label={t('bots.renameAction')}
                          size="sm"
                          data-rename-group={g.group_id}
                          onClick={() => startRename({ kind: 'group', id: g.group_id }, g.display_name)}
                        >
                          <Icon name="edit" size={12} />
                        </IconButton>
                        <IconButton
                          label={t('common.delete')}
                          size="sm"
                          data-delete-group={g.group_id}
                          onClick={() => void handleDeleteGroup(g)}
                        >
                          <Icon name="trash" size={12} />
                        </IconButton>
                      </div>
                    </div>
                  </ContextMenuTrigger>
                  <ContextMenuContent>
                    <ContextMenuItem
                      icon={<Icon name="edit" size={14} />}
                      onSelect={() => startRename({ kind: 'group', id: g.group_id }, g.display_name)}
                    >
                      {t('bots.renameAction')}
                    </ContextMenuItem>
                    <ContextMenuItem
                      icon={<Icon name="trash" size={14} />}
                      className="text-red-ink [&_svg]:text-red"
                      onSelect={() => void handleDeleteGroup(g)}
                    >
                      {t('common.delete')}
                    </ContextMenuItem>
                  </ContextMenuContent>
                </ContextMenu>
              )
            })}
          </div>

          <div className="mb-1.5 px-2 text-[11.5px] font-medium text-ink-3">
            {t('bots.sectionBots')} ({bots.length})
          </div>
          <div className="flex flex-col gap-0.5">
            {bots.map((b) => {
              const active = selectedBotId === b.bot_id
              const isRenaming = renamingTarget?.kind === 'bot' && renamingTarget.id === b.bot_id
              if (isRenaming) {
                return (
                  <div key={b.bot_id} className="flex items-center gap-1 px-1 py-0.5">
                    <Input
                      autoFocus
                      data-inline-rename-input
                      aria-label={t('bots.renameLabel')}
                      value={renameDraft}
                      onChange={(e) => setRenameDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') {
                          e.preventDefault()
                          void commitRename()
                        } else if (e.key === 'Escape') {
                          e.preventDefault()
                          setRenamingTarget(null)
                        }
                      }}
                      onBlur={() => void commitRename()}
                      className="h-8 text-[12.5px]"
                    />
                  </div>
                )
              }
              return (
                <ContextMenu key={b.bot_id}>
                  <ContextMenuTrigger asChild>
                    <div
                      className={[
                        'group/row flex h-9 items-center gap-1 rounded-[var(--r-sm)] pr-1 transition-colors',
                        active ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                      ].join(' ')}
                    >
                      <button
                        type="button"
                        data-bot-item={b.bot_id}
                        onClick={() => selectBot(b.bot_id)}
                        className={[
                          'hx-focus flex h-full min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 text-left text-[13px]',
                          active ? 'font-medium text-ink' : '',
                        ].join(' ')}
                      >
                        <BotAvatarWithPresence
                          id={b.bot_id}
                          name={b.display_name}
                          colorToken={b.color_token}
                          customAvatar={resolveAvatar('bot', b.bot_id, b.avatar?.hash)}
                          variant="menu"
                          cutoutBg="page"
                        />
                        <span className="min-w-0 flex-1 truncate">{stripLeadingEmoji(b.display_name)}</span>
                        {b.tool_permissions.kind === 'read_only' && (
                          <Badge
                            variant="neutral"
                            data-bot-readonly-badge={b.bot_id}
                            className="shrink-0 group-hover/row:hidden group-focus-within/row:hidden"
                          >
                            {t('bots.permReadOnlyBadge')}
                          </Badge>
                        )}
                      </button>
                      <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity duration-150 group-hover/row:opacity-100 group-focus-within/row:opacity-100">
                        <IconButton
                          label={t('bots.renameAction')}
                          size="sm"
                          data-rename-bot={b.bot_id}
                          onClick={() => startRename({ kind: 'bot', id: b.bot_id }, b.display_name)}
                        >
                          <Icon name="edit" size={12} />
                        </IconButton>
                        <IconButton
                          label={t('common.delete')}
                          size="sm"
                          data-delete-bot={b.bot_id}
                          onClick={() => void handleDeleteBot(b)}
                        >
                          <Icon name="trash" size={12} />
                        </IconButton>
                      </div>
                    </div>
                  </ContextMenuTrigger>
                  <ContextMenuContent>
                    <ContextMenuItem
                      icon={<Icon name="edit" size={14} />}
                      onSelect={() => startRename({ kind: 'bot', id: b.bot_id }, b.display_name)}
                    >
                      {t('bots.renameAction')}
                    </ContextMenuItem>
                    <ContextMenuItem
                      icon={<Icon name="trash" size={14} />}
                      className="text-red-ink [&_svg]:text-red"
                      onSelect={() => void handleDeleteBot(b)}
                    >
                      {t('common.delete')}
                    </ContextMenuItem>
                  </ContextMenuContent>
                </ContextMenu>
              )
            })}
          </div>
        </aside>

        {/* Right Detail Panel */}
        <div className="flex-1 overflow-y-auto p-6">
          {selectedBot ? (
            <div className="mx-auto flex max-w-[780px] flex-col gap-4" data-slot="bot-detail">
              {/* Compact Bot Header (48px editable avatar + Start Chat) */}
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-[var(--r-card)] bg-surface px-4 py-3 shadow-[var(--shadow-card)]">
                <div className="flex min-w-0 items-center gap-3">
                  <BotAvatarWithPresence
                    id={selectedBot.bot_id}
                    name={selectedBot.display_name}
                    colorToken={selectedBot.color_token}
                    customAvatar={resolveAvatar('bot', selectedBot.bot_id, selectedBot.avatar?.hash)}
                    variant="detail"
                    editable
                    onEditAvatar={() =>
                      setAvatarDialogTarget({
                        mode: 'bot',
                        entityId: selectedBot.bot_id,
                        entityName: selectedBot.display_name,
                        colorToken: selectedBot.color_token,
                      })
                    }
                  />
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <h2 className="truncate text-[16px] font-semibold tracking-[-.01em] text-ink">
                        {stripLeadingEmoji(selectedBot.display_name)}
                      </h2>
                      {selectedBot.tool_permissions.kind === 'read_only' && (
                        <Badge variant="neutral" data-bot-readonly-badge={selectedBot.bot_id}>
                          {t('bots.permReadOnlyBadge')}
                        </Badge>
                      )}
                    </div>
                    <p className="font-mono text-[11.5px] text-ink-3">
                      {t('bots.soulRev', { rev: selectedBot.soul.soul_rev })}
                    </p>
                  </div>
                </div>
                <Button
                  size="sm"
                  variant="primary"
                  data-bot-start-chat-btn
                  onClick={() =>
                    void createNewSession(
                      { kind: 'direct_bot', bot_id: selectedBot.bot_id },
                      resolveBotStartWorkspace(selectedBot),
                      selectedBot.display_name,
                    )
                  }
                >
                  <Icon name="message" size={13} />
                  {t('bots.botStartChat')}
                </Button>
              </div>

              {/* 5 Horizontal Segmented Tabs (P0-4) */}
              <div className="overflow-x-auto pb-0.5">
                <Segmented
                  value={activeBotTab}
                  onValueChange={(v) => setActiveBotTab(v as BotDetailTab)}
                  aria-label={selectedBot.display_name}
                  data-slot="bot-detail-tabs"
                >
                  <SegmentedItem value="soul" data-bot-tab="soul">
                    {t('bots.tabSoul')}
                  </SegmentedItem>
                  <SegmentedItem value="chain" data-bot-tab="chain">
                    {t('bots.tabChain')}
                  </SegmentedItem>
                  <SegmentedItem value="capabilities" data-bot-tab="capabilities">
                    {t('bots.tabCapabilities')}
                  </SegmentedItem>
                  <SegmentedItem value="lookaround" data-bot-tab="lookaround">
                    {t('bots.tabPatrol')}
                  </SegmentedItem>
                  <SegmentedItem value="memory" data-bot-tab="memory">
                    {t('bots.tabMemory')}
                  </SegmentedItem>
                </Segmented>
              </div>

              {activeBotTab === 'soul' && <BotIdentitySoulTab bot={selectedBot} />}
              {activeBotTab === 'chain' && <BotEngineChainTab bot={selectedBot} />}
              {activeBotTab === 'capabilities' && (
                <BotCapabilitiesTab bot={selectedBot} activeWorkspaceScope={activeWorkspaceScope} />
              )}
              {activeBotTab === 'lookaround' && <BotPatrolAutomationTab bot={selectedBot} />}
              {activeBotTab === 'memory' && (
                <BotMemoryTab bot={selectedBot} activeWorkspaceScope={activeWorkspaceScope} />
              )}
            </div>
          ) : selectedGroup ? (
            <div className="mx-auto flex max-w-[760px] flex-col gap-5">
              <GroupDetailPanel
                group={selectedGroup}
                bots={bots}
                activeWorkspaceScope={activeWorkspaceScope}
                onEditAvatar={() =>
                  setAvatarDialogTarget({
                    mode: 'group',
                    entityId: selectedGroup.group_id,
                    entityName: selectedGroup.display_name,
                  })
                }
              />

              <Card data-slot="bots-group-tasks-card">
                <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-2">
                  <CardTitle>
                    {t('group.tasksTitle')} ({filteredGroupTasks.length})
                  </CardTitle>
                  <div
                    role="group"
                    aria-label={t('group.taskStatusFilterAria')}
                    data-slot="group-task-status-filters"
                    className="flex flex-wrap items-center gap-1"
                  >
                    {GROUP_TASK_FILTERS.map((filter) => {
                      const active = taskStatusFilter === filter
                      return (
                        <Button
                          key={filter}
                          size="xs"
                          variant={active ? 'primary' : 'ghost'}
                          aria-pressed={active}
                          data-group-task-filter={filter}
                          onClick={() => setTaskStatusFilter(filter)}
                        >
                          {filter === 'all'
                            ? t('group.taskFilterAll')
                            : t(`group.taskStatus.${filter}`)}
                        </Button>
                      )
                    })}
                  </div>
                </CardHeader>
                <CardContent className="flex flex-col gap-2">
                  {filteredGroupTasks.length === 0 ? (
                    <div className="rounded-[var(--r-sm)] bg-inset px-3 py-4 text-center text-[12px] text-ink-3">
                      {t('group.tasksEmptyFiltered')}
                    </div>
                  ) : (
                    filteredGroupTasks.map((task) => {
                      const isClosed = task.status === 'done' || task.status === 'cancelled'
                      const ownerName = task.owner_bot_id
                        ? bots.find((b) => b.bot_id === task.owner_bot_id)?.display_name ??
                          task.owner_bot_id
                        : null
                      return (
                        <div
                          key={task.task_id}
                          data-group-task-row={task.task_id}
                          data-group-task-status={task.status}
                          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 ring-1 ring-line-soft"
                        >
                          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
                            <span className="truncate text-[12.5px] font-medium text-ink">
                              {task.title}
                            </span>
                            <Badge
                              variant="neutral"
                              data-group-task-status-badge={task.status}
                            >
                              <Dot tone={groupTaskStatusDotTone(task.status)} />
                              {t(`group.taskStatus.${task.status}`)}
                            </Badge>
                            {ownerName && <span className="hx-role-pill">{ownerName}</span>}
                          </div>
                          {!isClosed && (
                            <Button
                              size="xs"
                              variant="default"
                              data-group-task-close-btn={task.task_id}
                              onClick={() =>
                                void updateGroupTask({
                                  taskId: task.task_id,
                                  expectedRev: task.rev,
                                  status: 'done',
                                })
                              }
                            >
                              <Icon name="check" size={12} />
                              {t('group.taskMarkDoneBtn')}
                            </Button>
                          )}
                        </div>
                      )
                    })
                  )}
                </CardContent>
              </Card>
            </div>
          ) : (
            <Empty icon="bot" title={t('bots.emptySelection')} />
          )}
        </div>
      </div>

      <GroupTaskCloseGuardDialog
        open={groupTaskCloseGuard !== null}
        task={groupTaskCloseGuard?.task ?? null}
        targetStatus={groupTaskCloseGuard?.targetStatus ?? 'done'}
        reasons={groupTaskCloseGuard?.reasons ?? []}
        actor="human"
        busy={groupTaskForceCloseBusy}
        errorMessage={groupTaskCloseGuardError}
        onForceClose={(reason, actor) => {
          if (!groupTaskCloseGuard) return
          return forceCloseGroupTask({
            taskId: groupTaskCloseGuard.task.task_id,
            expectedRev: groupTaskCloseGuard.task.rev,
            targetStatus: groupTaskCloseGuard.targetStatus,
            forceReason: reason,
            actor,
          })
        }}
        onDismiss={dismissGroupTaskCloseGuard}
      />

      {avatarDialogTarget && (
        <AvatarSetupDialog
          open
          onOpenChange={(next) => {
            if (!next) setAvatarDialogTarget(null)
          }}
          mode={avatarDialogTarget.mode}
          entityId={avatarDialogTarget.entityId}
          entityName={avatarDialogTarget.entityName}
          colorToken={avatarDialogTarget.mode === 'bot' ? avatarDialogTarget.colorToken : undefined}
          groupMembers={
            avatarDialogTarget.mode === 'group' && selectedGroup
              ? selectedGroup.member_bot_ids
                  .map((id) => bots.find((b) => b.bot_id === id))
                  .filter((b): b is Bot => Boolean(b))
                  .map((m) => ({
                    id: m.bot_id,
                    name: m.display_name,
                    colorToken: m.color_token,
                    customAvatar: resolveAvatar('bot', m.bot_id, m.avatar?.hash),
                  }))
              : []
          }
          currentAvatar={resolveAvatar(
            avatarDialogTarget.mode,
            avatarDialogTarget.entityId,
            avatarDialogTarget.mode === 'bot'
              ? bots.find((b) => b.bot_id === avatarDialogTarget.entityId)?.avatar?.hash ?? null
              : groups.find((g) => g.group_id === avatarDialogTarget.entityId)?.avatar?.hash ?? null,
          )}
          avatarHash={
            avatarDialogTarget.mode === 'bot'
              ? bots.find((b) => b.bot_id === avatarDialogTarget.entityId)?.avatar?.hash ?? null
              : groups.find((g) => g.group_id === avatarDialogTarget.entityId)?.avatar?.hash ?? null
          }
          onSave={(meta) => {
            setCustomAvatar(customAvatarKey(avatarDialogTarget.mode, avatarDialogTarget.entityId), meta)
            setAvatarDialogTarget(null)
          }}
        />
      )}
    </div>
  )
}
