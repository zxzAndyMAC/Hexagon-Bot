// Cohesive project row with hover/focus-within IDE micro-buttons + right-click ContextMenu (D37 neutral).
import { useTranslation } from 'react-i18next'
import {
  BookmarkPlus,
  Code2,
  ExternalLink,
  Folder,
  FolderGit2,
  GitBranch,
  MessageSquarePlus,
  Pencil,
  Pin,
  PinOff,
  Terminal,
  Trash2,
  Unlink,
} from 'lucide-react'
import type { WorkspaceScopeId } from '@hexagon/protocol-ts'
import type { UnifiedProjectItem } from '@/lib/projectsModel'
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from '@/components/ui/context-menu'

export interface SidebarProjectRowProps {
  item: UnifiedProjectItem
  selected: boolean
  externalEditorLabel: string
  onSelect: (scopeId: WorkspaceScopeId) => void
  onOpenBuiltinIde: (scopeId: WorkspaceScopeId) => void
  onOpenExternalEditor: (scopeId: WorkspaceScopeId) => void
  onOpenExternalTerminal: (scopeId: WorkspaceScopeId) => void
  onNewChat: (item: UnifiedProjectItem) => void
  onTogglePin: (item: UnifiedProjectItem) => void
  onEdit: (item: UnifiedProjectItem) => void
  onRemove: (item: UnifiedProjectItem) => void
  onSaveWorkspace: (item: UnifiedProjectItem) => void
  onUnbindWorkspace: (item: UnifiedProjectItem) => void
}

export function SidebarProjectRow({
  item,
  selected,
  externalEditorLabel,
  onSelect,
  onOpenBuiltinIde,
  onOpenExternalEditor,
  onOpenExternalTerminal,
  onNewChat,
  onTogglePin,
  onEdit,
  onRemove,
  onSaveWorkspace,
  onUnbindWorkspace,
}: SidebarProjectRowProps) {
  const { t } = useTranslation()

  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>
        <div
          data-sidebar-project-row={item.scopeId}
          data-project-source={item.source}
          data-project-selected={selected ? 'true' : undefined}
          className={[
            'group/projrow relative flex items-center gap-1 rounded-[var(--r-sm)] px-1.5 py-1 transition-colors',
            selected
              ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
              : 'text-ink-2 hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          <button
            type="button"
            aria-pressed={selected}
            data-sidebar-project-select={item.scopeId}
            onClick={() => onSelect(item.scopeId)}
            className="hx-focus flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left"
          >
            {item.kind === 'git_repo' ? (
              <FolderGit2 className="size-3.5 shrink-0 text-ink-3" />
            ) : (
              <Folder className="size-3.5 shrink-0 text-ink-3" />
            )}
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1">
                <span className="min-w-0 flex-1 truncate text-[12px] font-medium" title={item.displayName}>
                  {item.displayName}
                </span>
                {item.linkedSessionCount > 0 && (
                  <span className="shrink-0 font-mono text-[10px] text-ink-3 tabular-nums">
                    {item.linkedSessionCount}
                  </span>
                )}
              </div>
              <div
                className="flex items-center gap-1.5 truncate text-[10.5px] text-ink-3"
                title={
                  item.kind === 'git_repo' && item.branch
                    ? `${item.branch}${item.worktreeCount > 0 ? ` · ${item.worktreeCount} wt` : ''}`
                    : `${t('projects.kindFolder')}${item.worktreeCount > 0 ? ` · ${item.worktreeCount} wt` : ''}`
                }
              >
                {item.kind === 'git_repo' && item.branch ? (
                  <span className="inline-flex min-w-0 items-center gap-0.5 truncate font-mono">
                    <GitBranch className="size-2.5 shrink-0" />
                    <span className="truncate">{item.branch}</span>
                  </span>
                ) : (
                  <span className="truncate">{t('projects.kindFolder')}</span>
                )}
                {item.worktreeCount > 0 && (
                  <span className="shrink-0 font-mono tabular-nums">· {item.worktreeCount} wt</span>
                )}
              </div>
            </div>
          </button>

          <div
            data-sidebar-project-actions={item.scopeId}
            className={[
              'pointer-events-none absolute inset-y-0.5 right-1 z-10 flex items-center gap-0.5 rounded-[var(--r-xs)] pl-1.5 opacity-0 transition-opacity group-focus-within/projrow:pointer-events-auto group-focus-within/projrow:opacity-100 group-hover/projrow:pointer-events-auto group-hover/projrow:opacity-100',
              selected ? 'bg-hover-2' : 'bg-hover',
            ].join(' ')}
          >
            <button
              type="button"
              data-sidebar-project-builtin-ide={item.scopeId}
              aria-label={t('projects.openInBuiltinIde')}
              title={t('projects.openInBuiltinIde')}
              onClick={(e) => {
                e.stopPropagation()
                onOpenBuiltinIde(item.scopeId)
              }}
              className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover-2 hover:text-ink"
            >
              <Code2 className="size-3" />
            </button>
            <button
              type="button"
              data-sidebar-project-external-editor={item.scopeId}
              aria-label={externalEditorLabel}
              title={externalEditorLabel}
              onClick={(e) => {
                e.stopPropagation()
                onOpenExternalEditor(item.scopeId)
              }}
              className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover-2 hover:text-ink"
            >
              <ExternalLink className="size-3" />
            </button>
            <button
              type="button"
              data-sidebar-project-new-chat={item.scopeId}
              aria-label={t('projects.newChatInProject')}
              title={t('projects.newChatInProject')}
              onClick={(e) => {
                e.stopPropagation()
                onNewChat(item)
              }}
              className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover-2 hover:text-ink"
            >
              <MessageSquarePlus className="size-3" />
            </button>
            {item.source === 'project' && item.project ? (
              <>
                <button
                  type="button"
                  data-sidebar-project-edit={item.project.project_id}
                  aria-label={t('projects.editBtn')}
                  title={t('projects.editBtn')}
                  onClick={(e) => {
                    e.stopPropagation()
                    onEdit(item)
                  }}
                  className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover-2 hover:text-ink"
                >
                  <Pencil className="size-3" />
                </button>
                <button
                  type="button"
                  data-sidebar-project-remove={item.project.project_id}
                  aria-label={t('projects.removeBtn')}
                  title={t('projects.removeBtn')}
                  onClick={(e) => {
                    e.stopPropagation()
                    onRemove(item)
                  }}
                  className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover-2 hover:text-red-ink"
                >
                  <Trash2 className="size-3" />
                </button>
              </>
            ) : (
              <>
                <button
                  type="button"
                  data-sidebar-project-save={item.scopeId}
                  aria-label={t('projects.saveAsProject')}
                  title={t('projects.saveAsProject')}
                  onClick={(e) => {
                    e.stopPropagation()
                    onSaveWorkspace(item)
                  }}
                  className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover-2 hover:text-ink"
                >
                  <BookmarkPlus className="size-3" />
                </button>
                <button
                  type="button"
                  data-sidebar-project-unbind={item.scopeId}
                  aria-label={t('projects.unbindWorkspace')}
                  title={t('projects.unbindWorkspace')}
                  onClick={(e) => {
                    e.stopPropagation()
                    onUnbindWorkspace(item)
                  }}
                  className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover-2 hover:text-red-ink"
                >
                  <Unlink className="size-3" />
                </button>
              </>
            )}
          </div>
        </div>
      </ContextMenuTrigger>

      <ContextMenuContent data-sidebar-project-context-menu={item.scopeId} className="z-[90] bg-surface">
        <ContextMenuItem
          data-sidebar-project-ctx-builtin-ide={item.scopeId}
          icon={<Code2 className="size-3.5 text-ink-3" />}
          onSelect={() => onOpenBuiltinIde(item.scopeId)}
        >
          <span className="min-w-0 truncate" title={t('projects.openInBuiltinIde')}>
            {t('projects.openInBuiltinIde')}
          </span>
        </ContextMenuItem>
        <ContextMenuItem
          data-sidebar-project-ctx-external-editor={item.scopeId}
          icon={<ExternalLink className="size-3.5 text-ink-3" />}
          onSelect={() => onOpenExternalEditor(item.scopeId)}
        >
          <span className="min-w-0 truncate" title={externalEditorLabel}>
            {externalEditorLabel}
          </span>
        </ContextMenuItem>
        <ContextMenuItem
          data-sidebar-project-ctx-external-terminal={item.scopeId}
          icon={<Terminal className="size-3.5 text-ink-3" />}
          onSelect={() => onOpenExternalTerminal(item.scopeId)}
        >
          <span className="min-w-0 truncate" title={t('projects.openInExternalTerminal')}>
            {t('projects.openInExternalTerminal')}
          </span>
        </ContextMenuItem>
        <ContextMenuItem
          data-sidebar-project-ctx-new-session={item.scopeId}
          icon={<MessageSquarePlus className="size-3.5 text-ink-3" />}
          onSelect={() => onNewChat(item)}
        >
          <span className="min-w-0 truncate" title={t('projects.newProjectSession')}>
            {t('projects.newProjectSession')}
          </span>
        </ContextMenuItem>
        <ContextMenuSeparator />
        {item.source === 'project' && item.project ? (
          <>
            <ContextMenuItem
              data-sidebar-project-ctx-pin={item.project.project_id}
              icon={item.pinned ? <PinOff className="size-3.5 text-ink-3" /> : <Pin className="size-3.5 text-ink-3" />}
              onSelect={() => onTogglePin(item)}
            >
              <span className="min-w-0 truncate">{item.pinned ? t('projects.unpin') : t('projects.pin')}</span>
            </ContextMenuItem>
            <ContextMenuItem
              data-sidebar-project-ctx-edit={item.project.project_id}
              icon={<Pencil className="size-3.5 text-ink-3" />}
              onSelect={() => onEdit(item)}
            >
              <span className="min-w-0 truncate">{t('projects.editBtn')}</span>
            </ContextMenuItem>
            <ContextMenuItem
              data-sidebar-project-ctx-remove={item.project.project_id}
              icon={<Trash2 className="size-3.5 text-red-ink" />}
              className="text-red-ink"
              onSelect={() => onRemove(item)}
            >
              <span className="min-w-0 truncate">{t('projects.removeBtn')}</span>
            </ContextMenuItem>
          </>
        ) : (
          <>
            <ContextMenuItem
              data-sidebar-project-ctx-save={item.scopeId}
              icon={<BookmarkPlus className="size-3.5 text-ink-3" />}
              onSelect={() => onSaveWorkspace(item)}
            >
              <span className="min-w-0 truncate">{t('projects.saveAsProject')}</span>
            </ContextMenuItem>
            <ContextMenuItem
              data-sidebar-project-ctx-unbind={item.scopeId}
              icon={<Unlink className="size-3.5 text-red-ink" />}
              className="text-red-ink"
              onSelect={() => onUnbindWorkspace(item)}
            >
              <span className="min-w-0 truncate">{t('projects.unbindWorkspace')}</span>
            </ContextMenuItem>
          </>
        )}
      </ContextMenuContent>
    </ContextMenu>
  )
}
