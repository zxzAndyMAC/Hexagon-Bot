// D28-2 + D39-4 + W34A-v3.4.1 Left Sidebar Projects & Bound Workspaces section (zero ceremony, real backend actions only).
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ChevronDown, ChevronRight, Plus } from 'lucide-react'
import { useAppStore } from '@/store'
import { pickPreferredDefaultBot } from '@/stores/streamDeltaCoalescer'
import { detectRecognizedLinkedWorktree } from '@/stores/ideWorkspaceSlice'
import { buildUnifiedProjectItems, type UnifiedProjectItem } from '@/lib/projectsModel'
import { formatPreferredEditorName } from '@/lib/projectIdeActions'
import { readableWorkspaceDisplayName, readableWorkspaceName } from '@/lib/workspaceScope'
import { toastInfo } from '@/toast'
import { SidebarProjectRow } from './SidebarProjectRow'

export function SidebarProjectsSection() {
  const { t } = useTranslation()
  const projects = useAppStore((s) => s.projects)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const sessions = useAppStore((s) => s.sessions)
  const worktreesByScope = useAppStore((s) => s.worktreesByScope)
  const bots = useAppStore((s) => s.bots)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const backends = useAppStore((s) => s.backends)
  const preferredEditor = useAppStore((s) => s.appSettings.preferred_editor)
  const sidebarProjectFilterScopeId = useAppStore((s) => s.sidebarProjectFilterScopeId)
  const setSidebarProjectFilterScopeId = useAppStore((s) => s.setSidebarProjectFilterScopeId)
  const setEditingProjectId = useAppStore((s) => s.setEditingProjectId)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const addProject = useAppStore((s) => s.addProject)
  const updateProject = useAppStore((s) => s.updateProject)
  const removeProject = useAppStore((s) => s.removeProject)
  const unbindWorkspace = useAppStore((s) => s.unbindWorkspace)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const openProjectInBuiltinIde = useAppStore((s) => s.openProjectInBuiltinIde)
  const openProjectInExternalEditor = useAppStore((s) => s.openProjectInExternalEditor)
  const openProjectInTerminal = useAppStore((s) => s.openProjectInTerminal)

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

  const defaultBotId =
    pickPreferredDefaultBot(bots, fallbackChains, backends)?.bot_id ??
    bots[0]?.bot_id ??
    'bot-architect'
  const editorName = formatPreferredEditorName(preferredEditor)
  const externalEditorLabel = editorName
    ? t('projects.openInExternalEditorNamed', { editor: editorName })
    : t('projects.openInExternalEditor')

  const handleAddProject = async () => {
    if (adding) return
    setAdding(true)
    try {
      const prevWorktreesByScope = useAppStore.getState().worktreesByScope
      const picked = await pickAndBindWorkspace(null, { registerOnly: true })
      if (picked && picked.status === 'bound' && picked.scope.kind !== 'unbound') {
        const pickedScope = picked.scope
        const stateAfter = useAppStore.getState()
        const existing = stateAfter.projects.find(
          (p) => !p.archived && p.workspace.kind !== 'unbound' && p.workspace.scope_id === pickedScope.scope_id,
        )
        if (existing) {
          setSidebarProjectFilterScopeId(pickedScope.scope_id)
          const safeName = readableWorkspaceDisplayName(existing.display_name, readableWorkspaceName(pickedScope, t('chat.workspaceBoundLabel')))
          const { recognized, activeBranch } = detectRecognizedLinkedWorktree(
            prevWorktreesByScope[pickedScope.scope_id] ?? [],
            stateAfter.worktreesByScope[pickedScope.scope_id] ?? [],
          )
          if (recognized) {
            const branch =
              activeBranch ||
              (pickedScope.kind === 'git_repo' ? pickedScope.branch : null) ||
              stateAfter.ideGitStatusByScope[pickedScope.scope_id]?.branch ||
              t('common.unknown')
            toastInfo(t('projects.worktreeRecognizedHint', { name: safeName, branch }))
          } else {
            toastInfo(t('projects.alreadyExistsHint', { name: safeName }))
          }
        } else {
          await addProject(pickedScope, {
            display_name: readableWorkspaceName(pickedScope, t('chat.workspaceBoundLabel')),
            default_bot_id: null,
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

  const handleTogglePin = async (item: UnifiedProjectItem) => {
    if (!item.project) return
    await updateProject(item.project.project_id, item.project.rev, { pinned: !item.project.pinned })
  }

  const handleRemoveProject = async (item: UnifiedProjectItem) => {
    if (!item.project) return
    await removeProject(item.project.project_id, item.project.rev)
  }

  const handleSaveWorkspace = async (item: UnifiedProjectItem) => {
    await addProject(item.workspace, {
      display_name: item.displayName,
      default_bot_id: null,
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
              <SidebarProjectRow
                key={item.scopeId}
                item={item}
                selected={selected}
                externalEditorLabel={externalEditorLabel}
                onSelect={(scopeId) => setSidebarProjectFilterScopeId(selected ? null : scopeId)}
                onOpenBuiltinIde={(scopeId) => void openProjectInBuiltinIde(scopeId)}
                onOpenExternalEditor={(scopeId) => void openProjectInExternalEditor(scopeId)}
                onOpenExternalTerminal={(scopeId) => void openProjectInTerminal(scopeId)}
                onNewChat={(it) => void handleNewProjectChat(it)}
                onTogglePin={(it) => void handleTogglePin(it)}
                onEdit={(it) => {
                  if (!it.project) return
                  setEditingProjectId(it.project.project_id)
                  setActiveView('projects')
                }}
                onRemove={(it) => void handleRemoveProject(it)}
                onSaveWorkspace={(it) => void handleSaveWorkspace(it)}
                onUnbindWorkspace={(it) => void handleUnbindWorkspace(it)}
              />
            )
          })}
        </div>
      )}
    </div>
  )
}
