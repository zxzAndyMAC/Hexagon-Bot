// D28-2 + D39-4 Left Sidebar Projects & Bound Workspaces section (zero ceremony, real backend actions only).
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  BookmarkPlus,
  ChevronDown,
  ChevronRight,
  Folder,
  FolderGit2,
  GitBranch,
  MessageSquarePlus,
  Pencil,
  Plus,
  Trash2,
  Unlink,
} from 'lucide-react'
import { useAppStore } from '@/store'
import { buildUnifiedProjectItems, type UnifiedProjectItem } from '@/lib/projectsModel'
import { readableWorkspaceDisplayName, readableWorkspaceName } from '@/lib/workspaceScope'
import { toastInfo } from '@/toast'

export function SidebarProjectsSection() {
  const { t } = useTranslation()
  const projects = useAppStore((s) => s.projects)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const sessions = useAppStore((s) => s.sessions)
  const worktreesByScope = useAppStore((s) => s.worktreesByScope)
  const bots = useAppStore((s) => s.bots)
  const sidebarProjectFilterScopeId = useAppStore((s) => s.sidebarProjectFilterScopeId)
  const setSidebarProjectFilterScopeId = useAppStore((s) => s.setSidebarProjectFilterScopeId)
  const setEditingProjectId = useAppStore((s) => s.setEditingProjectId)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const addProject = useAppStore((s) => s.addProject)
  const removeProject = useAppStore((s) => s.removeProject)
  const unbindWorkspace = useAppStore((s) => s.unbindWorkspace)
  const createNewSession = useAppStore((s) => s.createNewSession)

  const [collapsed, setCollapsed] = useState(false)
  const [adding, setAdding] = useState(false)

  const items = useMemo(
    () =>
      buildUnifiedProjectItems(
        projects,
        boundWorkspaces,
        sessions,
        worktreesByScope,
        t('chat.workspaceBoundLabel'),
      ),
    [projects, boundWorkspaces, sessions, worktreesByScope, t],
  )

  const defaultBotId = bots[0]?.bot_id ?? 'bot-architect'

  const handleAddProject = async () => {
    if (adding) return
    setAdding(true)
    try {
      const picked = await pickAndBindWorkspace()
      if (picked && picked.status === 'bound' && picked.scope.kind !== 'unbound') {
        const pickedScope = picked.scope
        const existing = useAppStore
          .getState()
          .projects.find((p) => !p.archived && p.workspace.kind !== 'unbound' && p.workspace.scope_id === pickedScope.scope_id)
        if (existing) {
          setSidebarProjectFilterScopeId(pickedScope.scope_id)
          const safeName = readableWorkspaceDisplayName(existing.display_name, readableWorkspaceName(pickedScope, t('chat.workspaceBoundLabel')))
          toastInfo(t('projects.alreadyExistsHint', { name: safeName }))
        } else {
          await addProject(pickedScope, {
            display_name: readableWorkspaceName(pickedScope, t('chat.workspaceBoundLabel')),
            default_bot_id: bots[0]?.bot_id ?? null,
            pinned: false,
          })
        }
      }
    } finally {
      setAdding(false)
    }
  }

  const handleNewProjectChat = async (item: UnifiedProjectItem) => {
    const botId = item.defaultBotId ?? defaultBotId
    await createNewSession({ kind: 'direct_bot', bot_id: botId }, item.workspace)
    setActiveView('chat')
  }

  const handleRemoveProject = async (item: UnifiedProjectItem) => {
    if (!item.project) return
    await removeProject(item.project.project_id, item.project.rev)
  }

  const handleSaveWorkspace = async (item: UnifiedProjectItem) => {
    await addProject(item.workspace, {
      display_name: item.displayName,
      default_bot_id: bots[0]?.bot_id ?? null,
      pinned: false,
    })
  }

  const handleUnbindWorkspace = async (item: UnifiedProjectItem) => {
    const ok = await unbindWorkspace(item.scopeId)
    if (ok && sidebarProjectFilterScopeId === item.scopeId) {
      setSidebarProjectFilterScopeId(null)
    }
  }

  return (
    <div
      data-slot="sidebar-projects-section"
      className="mt-2.5 flex shrink-0 flex-col border-t border-line-soft pt-2"
    >
      <div className="flex items-center justify-between gap-1 px-2 pb-1">
        <button
          type="button"
          data-sidebar-projects-toggle
          aria-expanded={!collapsed}
          onClick={() => setCollapsed((v) => !v)}
          className="hx-focus flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded-[var(--r-xs)] px-1 py-0.5 text-[11px] font-medium text-ink-3 transition-colors hover:text-ink-2"
        >
          {collapsed ? <ChevronRight className="size-3 shrink-0" /> : <ChevronDown className="size-3 shrink-0" />}
          <span className="truncate">
            {t('sidebar.navProjects')} ({items.length})
          </span>
        </button>
        <button
          type="button"
          data-sidebar-add-project-btn
          disabled={adding}
          aria-label={t('projects.addBtn')}
          title={t('projects.addBtn')}
          onClick={() => void handleAddProject()}
          className="hx-focus inline-flex size-6 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-xs)] text-ink-3 transition-colors hover:bg-hover hover:text-ink disabled:cursor-default disabled:opacity-50"
        >
          <Plus className="size-3.5" />
        </button>
      </div>

      {!collapsed && items.length === 0 && (
        <div className="px-2 pb-1">
          <button
            type="button"
            data-sidebar-empty-add-project-btn
            disabled={adding}
            onClick={() => void handleAddProject()}
            className="hx-focus flex h-7 w-full cursor-pointer items-center gap-1.5 rounded-[var(--r-sm)] px-2 text-[12px] text-ink-3 transition-colors hover:bg-hover hover:text-ink disabled:cursor-default disabled:opacity-50"
          >
            <Plus className="size-3.5 shrink-0" />
            <span className="truncate">{t('projects.sidebarEmptyAdd')}</span>
          </button>
        </div>
      )}

      {!collapsed && items.length > 0 && (
        <div className="flex max-h-[200px] flex-col gap-0.5 overflow-y-auto px-2 pb-1">
          {items.map((item) => {
            const selected = sidebarProjectFilterScopeId === item.scopeId
            return (
              <div
                key={item.scopeId}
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
                  onClick={() => setSidebarProjectFilterScopeId(selected ? null : item.scopeId)}
                  className="hx-focus flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left"
                >
                  {item.kind === 'git_repo' ? (
                    <FolderGit2 className="size-3.5 shrink-0 text-ink-3" />
                  ) : (
                    <Folder className="size-3.5 shrink-0 text-ink-3" />
                  )}
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1">
                      <span className="min-w-0 flex-1 truncate text-[12px] font-medium">
                        {item.displayName}
                      </span>
                      {item.linkedSessionCount > 0 && (
                        <span className="shrink-0 font-mono text-[10px] text-ink-3 tabular-nums">
                          {item.linkedSessionCount}
                        </span>
                      )}
                    </div>
                    <div className="flex items-center gap-1.5 truncate text-[10.5px] text-ink-3">
                      {item.kind === 'git_repo' && item.branch ? (
                        <span className="inline-flex min-w-0 items-center gap-0.5 truncate font-mono">
                          <GitBranch className="size-2.5 shrink-0" />
                          <span className="truncate">{item.branch}</span>
                        </span>
                      ) : (
                        <span className="truncate">{t('projects.kindFolder')}</span>
                      )}
                      {item.worktreeCount > 0 && (
                        <span className="shrink-0 font-mono tabular-nums">
                          · {item.worktreeCount} wt
                        </span>
                      )}
                    </div>
                  </div>
                </button>

                <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity group-focus-within/projrow:opacity-100 group-hover/projrow:opacity-100">
                  <button
                    type="button"
                    data-sidebar-project-new-chat={item.scopeId}
                    aria-label={t('projects.newChatInProject')}
                    title={t('projects.newChatInProject')}
                    onClick={(e) => {
                      e.stopPropagation()
                      void handleNewProjectChat(item)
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
                          setEditingProjectId(item.project!.project_id)
                          setActiveView('projects')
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
                          void handleRemoveProject(item)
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
                          void handleSaveWorkspace(item)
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
                          void handleUnbindWorkspace(item)
                        }}
                        className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover-2 hover:text-red-ink"
                      >
                        <Unlink className="size-3" />
                      </button>
                    </>
                  )}
                </div>
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}
