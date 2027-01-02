// Extracted Target Bot/Group & Workspace/Branch Popovers for ChatHeader (P0-1 / D40).
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Link2 } from 'lucide-react'
import type { BotId, SessionId, WorkspaceScope } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { EMPTY_WORKSPACE_SETS, selectPrimaryWorkspaceSet } from '@/stores/workspaceWorkbenchSlice'
import { stripLeadingEmoji } from '@/lib/grapheme'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { makeDemoWorkspaceFromPath, readableWorkspaceName, type BoundWorkspaceScope } from '@/lib/workspaceScope'
import { Icon } from '@/components/Icon'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'

export function ChatTargetPopover({
  open,
  isColdStart,
  target,
  targetName,
  dense = false,
  onOpenChange,
  onCloseAutoFocus,
  onPickTarget,
}: {
  open: boolean
  isColdStart: boolean
  target: { kind: 'direct_bot'; bot_id: BotId } | { kind: 'group_chat'; group_id: string } | undefined
  targetName: string
  dense?: boolean
  onOpenChange: (open: boolean) => void
  onCloseAutoFocus: (e: Event) => void
  onPickTarget: (
    nextTarget: { kind: 'direct_bot'; bot_id: BotId } | { kind: 'group_chat'; group_id: string },
    title: string,
  ) => void
}) {
  const { t } = useTranslation()
  const bots = useAppStore((s) => s.bots)
  const groups = useAppStore((s) => s.groups)
  const resolveAvatar = useAvatarResolver(
    useMemo(() => bots.map((b) => b.avatar?.hash), [bots]),
  )

  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>
        <button
          type="button"
          data-target-capsule
          aria-label={targetName}
          title={targetName}
          className={[
            'hx-focus h-[26px] min-w-0 max-w-[150px] shrink cursor-pointer items-center gap-1 rounded-full bg-inset px-2 text-[11.5px] text-ink-2 ring-1 ring-line-soft transition-colors hover:bg-hover hover:text-ink',
            dense ? 'hidden @[380px]:inline-flex' : 'inline-flex',
          ].join(' ')}
        >
          <Icon name={target?.kind === 'group_chat' ? 'users' : 'bot'} size={12} className="shrink-0" />
          <span
            className={[
              'hidden min-w-0 max-w-[110px] truncate',
              dense ? '@[920px]:inline' : '@md:inline',
            ].join(' ')}
          >
            {targetName}
          </span>
          <Icon name="chevron-down" size={11} className="shrink-0 text-ink-3" />
        </button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        className="w-64 p-1.5"
        data-slot="target-popover"
        onCloseAutoFocus={onCloseAutoFocus}
      >
        {!isColdStart && (
          <div className="mb-1 rounded-[var(--r-xs)] bg-inset px-2 py-1 text-[11px] text-ink-2">
            {t('chat.targetNewSessionHint')}
          </div>
        )}
        <div className="px-2 py-1 text-[11px] text-ink-3">{t('bots.sectionBots')}</div>
        {bots.map((b) => {
          const isCurrent = target?.kind === 'direct_bot' && target.bot_id === b.bot_id
          return (
            <button
              key={b.bot_id}
              type="button"
              data-target-option-bot={b.bot_id}
              data-target-active={isCurrent ? 'true' : undefined}
              aria-current={isCurrent ? 'true' : undefined}
              onClick={() => onPickTarget({ kind: 'direct_bot', bot_id: b.bot_id }, b.display_name)}
              className={[
                'flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[12.5px] hover:bg-hover',
                isCurrent ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:text-ink',
              ].join(' ')}
            >
              <BotAvatarWithPresence
                id={b.bot_id}
                name={b.display_name}
                colorToken={b.color_token}
                customAvatar={resolveAvatar('bot', b.bot_id, b.avatar?.hash)}
                variant="menu"
                cutoutBg="surface"
              />
              <span className="min-w-0 flex-1 truncate">{stripLeadingEmoji(b.display_name)}</span>
              {isCurrent ? (
                <Icon name="check" size={13} className="shrink-0 text-ink" />
              ) : !isColdStart ? (
                <span className="shrink-0 text-[10.5px] text-ink-3" data-target-new-session>
                  {t('chat.targetNewSessionTag')}
                </span>
              ) : null}
            </button>
          )
        })}
        {groups.length > 0 && (
          <>
            <div className="mt-1 border-t border-line-soft px-2 pt-1.5 pb-1 text-[11px] text-ink-3">
              {t('bots.sectionGroups')}
            </div>
            {groups.map((g) => {
              const isCurrent = target?.kind === 'group_chat' && target.group_id === g.group_id
              return (
                <button
                  key={g.group_id}
                  type="button"
                  data-target-option-group={g.group_id}
                  data-target-active={isCurrent ? 'true' : undefined}
                  aria-current={isCurrent ? 'true' : undefined}
                  onClick={() => onPickTarget({ kind: 'group_chat', group_id: g.group_id }, g.display_name)}
                  className={[
                    'flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[12.5px] hover:bg-hover',
                    isCurrent ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:text-ink',
                  ].join(' ')}
                >
                  <Icon name="users" size={14} className="text-ink-2" />
                  <span className="min-w-0 flex-1 truncate">{g.display_name}</span>
                  {isCurrent ? (
                    <Icon name="check" size={13} className="shrink-0 text-ink" />
                  ) : !isColdStart ? (
                    <span className="shrink-0 text-[10.5px] text-ink-3" data-target-new-session>
                      {t('chat.targetNewSessionTag')}
                    </span>
                  ) : null}
                </button>
              )
            })}
          </>
        )}
      </PopoverContent>
    </Popover>
  )
}

export function ChatWorkspacePopover({
  open,
  sessionId,
  workspace,
  trustedWorkspaces,
  isTauriMode,
  dense = false,
  onOpenChange,
  onCloseAutoFocus,
}: {
  open: boolean
  sessionId: SessionId | null
  workspace: WorkspaceScope
  trustedWorkspaces: BoundWorkspaceScope[]
  isTauriMode: boolean
  dense?: boolean
  onOpenChange: (open: boolean) => void
  onCloseAutoFocus: (e: Event) => void
}) {
  const { t } = useTranslation()
  const pickingWorkspace = useAppStore((s) => s.pickingWorkspace)
  const unbindingWorkspaceId = useAppStore((s) => s.unbindingWorkspaceId)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const unbindWorkspace = useAppStore((s) => s.unbindWorkspace)
  const bindWorkspace = useAppStore((s) => s.bindWorkspace)
  const detachWorkspace = useAppStore((s) => s.detachWorkspace)
  const setSidecarTab = useAppStore((s) => s.setSidecarTab)
  const setSidecarOpen = useAppStore((s) => s.setSidecarOpen)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const workspaceSets = useAppStore((s) => s.workspaceSets ?? EMPTY_WORKSPACE_SETS)
  const [workspaceInput, setWorkspaceInput] = useState('')

  const activeWorkspaceSet = useMemo(
    () =>
      workspace.kind !== 'unbound'
        ? selectPrimaryWorkspaceSet(workspaceSets, workspace.scope_id)
        : null,
    [workspace, workspaceSets],
  )
  const linkedRoots = activeWorkspaceSet?.linked_roots ?? []

  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      {workspace.kind === 'unbound' ? (
        <Tooltip open={open ? false : undefined}>
          <TooltipTrigger asChild>
            <PopoverTrigger asChild>
              <button
                type="button"
                data-workspace-capsule
                aria-label={t('chat.workspaceUnbound')}
                className={[
                  'hx-focus h-[26px] min-w-0 shrink cursor-pointer items-center gap-1 rounded-full bg-inset px-2 text-[11.5px] text-ink-3 ring-1 ring-line-soft transition-colors hover:bg-hover hover:text-ink',
                  dense ? 'hidden @[380px]:inline-flex' : 'inline-flex',
                ].join(' ')}
              >
                <Icon name="folder" size={12} className="shrink-0" />
                <span className="hidden min-w-0 truncate @lg:inline">{t('chat.workspaceUnbound')}</span>
              </button>
            </PopoverTrigger>
          </TooltipTrigger>
          <TooltipContent data-workspace-unbound-tooltip>
            {t('chat.unboundIsolationNotice')}
          </TooltipContent>
        </Tooltip>
      ) : (
        <Tooltip open={open ? false : undefined}>
          <TooltipTrigger asChild>
            <PopoverTrigger asChild>
              <button
                type="button"
                data-workspace-capsule
                aria-label={readableWorkspaceName(workspace, t('chat.workspaceBoundLabel'))}
                className={[
                  'hx-focus h-[26px] min-w-0 max-w-[130px] shrink cursor-pointer items-center gap-1.5 rounded-full bg-inset px-2 text-[11.5px] text-ink-2 ring-1 ring-line-soft transition-colors hover:bg-hover hover:text-ink @lg:max-w-[220px] @lg:px-2.5 @xl:max-w-[260px]',
                  dense ? 'hidden @[380px]:inline-flex' : 'inline-flex',
                ].join(' ')}
              >
                <Icon name="folder" size={12} className="shrink-0" />
                <span
                  className={[
                    'hidden min-w-0 truncate font-mono',
                    dense ? '@[560px]:inline' : '@md:inline',
                  ].join(' ')}
                  data-workspace-display-name
                >
                  {readableWorkspaceName(workspace, t('chat.workspaceBoundLabel'))}
                </span>
                {workspace.kind === 'git_repo' && workspace.branch && (
                  <span
                    className={[
                      'hidden shrink-0 items-center gap-0.5 font-mono text-[11px] text-ink-3',
                      dense ? '@[960px]:inline-flex' : '@xl:inline-flex',
                    ].join(' ')}
                  >
                    <Icon name="branch" size={11} />
                    {workspace.branch}
                  </span>
                )}
                {workspace.kind === 'git_repo' && workspace.dirty_count > 0 && (
                  <span className="hidden shrink-0 font-mono text-[10.5px] text-ink-3 @2xl:inline">
                    {workspace.dirty_count === 1
                      ? t('chat.workspaceDirtyOne', { count: workspace.dirty_count })
                      : t('chat.workspaceDirty', { count: workspace.dirty_count })}
                  </span>
                )}
                {activeWorkspaceSet && linkedRoots.length > 0 && (
                  <span
                    data-workspace-set-badge
                    aria-label={t('p2b.workspaceSetBadgeAria', {
                      name: activeWorkspaceSet.display_name,
                      count: linkedRoots.length,
                    })}
                    className="inline-flex shrink-0 items-center gap-0.5 rounded-full bg-surface px-1.5 py-0.5 font-mono text-[10px] text-ink-2 ring-1 ring-line-soft"
                  >
                    <Link2 className="size-2.5 shrink-0 text-ink-3" aria-hidden="true" />
                    <span>+{linkedRoots.length}</span>
                  </span>
                )}
              </button>
            </PopoverTrigger>
          </TooltipTrigger>
          <TooltipContent data-workspace-scope-tooltip>
            {t('chat.workspaceScopeTooltip', {
              name: readableWorkspaceName(workspace, t('chat.workspaceBoundLabel')),
            })}
          </TooltipContent>
        </Tooltip>
      )}
      <PopoverContent
        align="start"
        className="max-h-[70vh] w-[360px] overflow-y-auto p-3"
        data-slot="workspace-popover"
        onCloseAutoFocus={onCloseAutoFocus}
      >
        <div className="mb-2 flex items-center justify-between gap-2">
          <span className="text-[12.5px] font-medium text-ink">{t('chat.workspaceBindPrompt')}</span>
        </div>
        <div className="flex flex-col gap-2.5">
          {workspace.kind === 'unbound' && (
            <div
              role="note"
              data-slot="workspace-unbound-isolation-notice"
              className="rounded-[var(--r-xs)] bg-inset px-2.5 py-2 text-[11.5px] leading-relaxed text-ink-2 ring-1 ring-line-soft"
            >
              {t('chat.unboundIsolationNotice')}
            </div>
          )}
          <Button
            size="xs"
            variant="primary"
            loading={pickingWorkspace}
            data-workspace-pick-btn
            onClick={async () => {
              const res = await pickAndBindWorkspace(sessionId)
              if (res?.status === 'bound') onOpenChange(false)
            }}
            className="w-full justify-center"
          >
            <Icon name="folder" size={12} />
            {t('chat.workspacePickFolder')}
          </Button>

          <div className="flex flex-col gap-1" data-slot="trusted-workspace-list">
            <div className="text-[11px] font-medium text-ink-2">{t('chat.workspaceTrustedHeading')}</div>
            {trustedWorkspaces.length === 0 ? (
              <div className="rounded-[var(--r-xs)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-2">
                {t('chat.workspaceEmptyTrusted')}
              </div>
            ) : (
              trustedWorkspaces.map((ws) => {
                const isCurrent = workspace.kind !== 'unbound' && workspace.scope_id === ws.scope_id
                const label = readableWorkspaceName(ws, t('chat.workspaceBoundLabel'))
                return (
                  <div key={ws.scope_id} className="flex items-center gap-1 rounded-[7px] pr-1 hover:bg-hover">
                    <button
                      type="button"
                      data-trusted-workspace={ws.scope_id}
                      onClick={() => {
                        if (!sessionId) return
                        void bindWorkspace(sessionId, ws)
                        onOpenChange(false)
                      }}
                      className="hx-focus flex h-8 min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[12px] text-ink"
                    >
                      <Icon name="folder" size={13} className="shrink-0 text-ink-2" />
                      <span className="min-w-0 flex-1 truncate font-mono">{label}</span>
                      {ws.kind === 'git_repo' && ws.branch && (
                        <span className="font-mono text-[11px] text-ink-2">{ws.branch}</span>
                      )}
                      {isCurrent && <Icon name="check" size={12} className="shrink-0 text-ink" />}
                    </button>
                    <IconButton
                      label={t('chat.workspaceUnbindPersistentAria', { name: label })}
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

          {workspace.kind === 'git_repo' && (
            <WorktreeGitHubPanel
              workspace={workspace}
              compact
              onOpenSidecarGit={() => {
                onOpenChange(false)
                setSidecarTab('git')
                setSidecarOpen(true)
              }}
            />
          )}

          {activeWorkspaceSet && workspace.kind !== 'unbound' && (
            <div
              data-slot="workspace-set-active-strip"
              className="flex flex-col gap-1.5 rounded-[var(--r-xs)] bg-inset px-2.5 py-2 ring-1 ring-line-soft"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex min-w-0 items-center gap-1.5 text-[11.5px] font-medium text-ink">
                  <Link2 className="size-3 shrink-0 text-ink-2" aria-hidden="true" />
                  <span className="truncate">{activeWorkspaceSet.display_name}</span>
                </div>
                <Button
                  size="xs"
                  variant="ghost"
                  data-workspace-set-manage-btn
                  onClick={() => {
                    onOpenChange(false)
                    setActiveView('projects')
                  }}
                >
                  {t('p2b.workspaceSetManage')}
                </Button>
              </div>
              <div className="flex items-center justify-between gap-2 text-[11px] text-ink-2">
                <span className="truncate font-mono">
                  {readableWorkspaceName(workspace, t('chat.workspaceBoundLabel'))}
                </span>
                <span className="shrink-0 text-[10.5px] text-ink-3">{t('p2b.workspaceSetPrimaryLabel')}</span>
              </div>
              {linkedRoots.length > 0 && (
                <div className="flex flex-col gap-1 border-t border-line-soft/70 pt-1">
                  {linkedRoots.map((root) => (
                    <div
                      key={`${root.alias}:${root.workspace_scope_id}`}
                      data-workspace-set-linked-row={root.alias}
                      className="flex items-center justify-between gap-2 text-[11px] text-ink-2"
                    >
                      <span className="min-w-0 truncate font-mono">
                        {root.alias}:// · {root.read_only ? t('p2b.readOnlyShort') : t('p2b.readWriteShort')}
                      </span>
                      {root.display_name && (
                        <span className="shrink-0 truncate text-[10.5px] text-ink-3">{root.display_name}</span>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}

          {workspace.kind !== 'unbound' && sessionId && (
            <Button
              size="xs"
              variant="ghost"
              className="justify-start text-red-ink"
              data-workspace-unbind-btn
              onClick={() => {
                void detachWorkspace(sessionId)
                onOpenChange(false)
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
                if (!sessionId || !workspaceInput.trim()) return
                void bindWorkspace(sessionId, makeDemoWorkspaceFromPath(workspaceInput))
                setWorkspaceInput('')
                onOpenChange(false)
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
  )
}
