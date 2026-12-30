// D28-2 Projects Manager View (view/add/edit/pin/remove projects without forcing Instant Chat ceremony).
// Strictly binds projects via host-native `pickAndBindWorkspace()` and removes bookmarks via `RemoveProject`
// without ever auto-unbinding workspaces (#232).
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { BookmarkPlus, Code2, Download, ExternalLink, Pin, PinOff, Search, Terminal, Unlink } from 'lucide-react'
import type { ProjectEntry } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { detectRecognizedLinkedWorktree } from '@/stores/ideWorkspaceSlice'
import { formatPreferredEditorName } from '@/lib/projectIdeActions'
import { readableWorkspaceDisplayName, readableWorkspaceName, type BoundWorkspaceScope } from '@/lib/workspaceScope'
import { toastInfo } from '@/toast'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Card } from '@/components/ui/card'
import { Input, Textarea } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { Empty } from '@/components/ui/empty'
import { WorkspaceSetPanel } from './WorkspaceSetPanel'
import { SafeCloneDialog } from './SafeCloneDialog'

export function ProjectsView() {
  const { t } = useTranslation()
  const projects = useAppStore((s) => s.projects)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const bots = useAppStore((s) => s.bots)
  const sessions = useAppStore((s) => s.sessions)
  const worktreesByScope = useAppStore((s) => s.worktreesByScope)
  const editingProjectId = useAppStore((s) => s.editingProjectId)
  const setEditingProjectId = useAppStore((s) => s.setEditingProjectId)
  const sidebarProjectFilterScopeId = useAppStore((s) => s.sidebarProjectFilterScopeId)
  const setSidebarProjectFilterScopeId = useAppStore((s) => s.setSidebarProjectFilterScopeId)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const addProject = useAppStore((s) => s.addProject)
  const updateProject = useAppStore((s) => s.updateProject)
  const removeProject = useAppStore((s) => s.removeProject)
  const unbindWorkspace = useAppStore((s) => s.unbindWorkspace)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const preferredEditor = useAppStore((s) => s.appSettings.preferred_editor)
  const openProjectInBuiltinIde = useAppStore((s) => s.openProjectInBuiltinIde)
  const openProjectInExternalEditor = useAppStore((s) => s.openProjectInExternalEditor)
  const openProjectInTerminal = useAppStore((s) => s.openProjectInTerminal)
  const setSafeCloneDialogOpen = useAppStore((s) => s.setSafeCloneDialogOpen)

  const editorName = formatPreferredEditorName(preferredEditor)
  const externalEditorLabel = editorName
    ? t('projects.openInExternalEditorNamed', { editor: editorName })
    : t('projects.openInExternalEditor')

  const [searchQuery, setSearchQuery] = useState('')
  const [editingId, setEditingId] = useState<string | null>(null)
  const [consumedEditId, setConsumedEditId] = useState<string | null>(null)
  const [nameDraft, setNameDraft] = useState('')
  const [rulesDraft, setRulesDraft] = useState('')
  const [botDraft, setBotDraft] = useState('')
  const [adding, setAdding] = useState(false)

  const boundByScope = useMemo(() => {
    const map = new Map<string, BoundWorkspaceScope>()
    for (const ws of boundWorkspaces) {
      map.set(ws.scope_id, ws)
    }
    return map
  }, [boundWorkspaces])

  const filteredProjects = useMemo(() => {
    const q = searchQuery.trim().toLowerCase()
    const sorted = projects
      .filter((p) => !p.archived)
      .sort((a, b) => Number(b.pinned) - Number(a.pinned))
    if (!q) return sorted
    return sorted.filter((p) => {
      const liveWs = p.workspace.kind !== 'unbound' ? (boundByScope.get(p.workspace.scope_id) ?? p.workspace) : p.workspace
      const fallbackName =
        liveWs.kind !== 'unbound' ? readableWorkspaceName(liveWs, t('chat.workspaceBoundLabel')) : t('chat.workspaceBoundLabel')
      const displayTitle = readableWorkspaceDisplayName(p.display_name, fallbackName)
      return (
        displayTitle.toLowerCase().includes(q) ||
        p.rules_markdown.toLowerCase().includes(q) ||
        (liveWs.kind === 'git_repo' && (liveWs.branch ?? '').toLowerCase().includes(q))
      )
    })
  }, [projects, boundByScope, searchQuery, t])

  const savedScopeIds = useMemo(() => {
    const ids = new Set<string>()
    for (const p of projects) {
      if (!p.archived && p.workspace.kind !== 'unbound') {
        ids.add(p.workspace.scope_id)
      }
    }
    return ids
  }, [projects])

  const unsavedBoundWorkspaces = useMemo(() => {
    const q = searchQuery.trim().toLowerCase()
    const unsaved = boundWorkspaces.filter((ws) => !savedScopeIds.has(ws.scope_id))
    if (!q) return unsaved
    return unsaved.filter(
      (ws) =>
        readableWorkspaceName(ws, t('chat.workspaceBoundLabel')).toLowerCase().includes(q) ||
        (ws.kind === 'git_repo' && (ws.branch ?? '').toLowerCase().includes(q)),
    )
  }, [boundWorkspaces, savedScopeIds, searchQuery, t])

  if (!editingProjectId && consumedEditId !== null) {
    setConsumedEditId(null)
  } else if (editingProjectId && editingProjectId !== consumedEditId) {
    setConsumedEditId(editingProjectId)
    const target = projects.find((p) => !p.archived && p.project_id === editingProjectId)
    if (target) {
      setEditingId(target.project_id)
      setNameDraft(target.display_name)
      setRulesDraft(target.rules_markdown)
      setBotDraft(target.default_bot_id ?? '')
    }
  }

  useEffect(() => {
    if (editingProjectId) {
      setEditingProjectId(null)
    }
  }, [editingProjectId, setEditingProjectId])

  const handleAddProject = async () => {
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
          const safeName = readableWorkspaceDisplayName(
            existing.display_name,
            readableWorkspaceName(pickedScope, t('chat.workspaceBoundLabel')),
          )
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
            default_bot_id: bots[0]?.bot_id ?? null,
            pinned: false,
          })
        }
      }
    } finally {
      setAdding(false)
    }
  }

  const openChatForWorkspace = async (ws: BoundWorkspaceScope) => {
    const botId = bots[0]?.bot_id ?? 'bot-architect'
    await createNewSession({ kind: 'direct_bot', bot_id: botId }, ws)
    setActiveView('chat')
  }

  const saveWorkspaceAsProject = async (ws: BoundWorkspaceScope) => {
    await addProject(ws, {
      display_name: readableWorkspaceName(ws, t('chat.workspaceBoundLabel')),
      default_bot_id: bots[0]?.bot_id ?? null,
      pinned: false,
    })
  }

  const handleUnbindWorkspace = async (scopeId: BoundWorkspaceScope['scope_id']) => {
    const ok = await unbindWorkspace(scopeId)
    if (ok && sidebarProjectFilterScopeId === scopeId) {
      setSidebarProjectFilterScopeId(null)
    }
  }

  const startEdit = (proj: ProjectEntry) => {
    setEditingId(proj.project_id)
    setNameDraft(proj.display_name)
    setRulesDraft(proj.rules_markdown)
    setBotDraft(proj.default_bot_id ?? '')
  }

  const saveEdit = async (proj: ProjectEntry) => {
    await updateProject(proj.project_id, proj.rev, {
      display_name: nameDraft.trim() || proj.display_name,
      default_bot_id: botDraft || null,
      rules_markdown: rulesDraft,
    })
    setEditingId(null)
  }

  const openChatForProject = async (proj: ProjectEntry) => {
    const botId = proj.default_bot_id ?? bots[0]?.bot_id ?? 'bot-architect'
    const liveWs = proj.workspace.kind !== 'unbound' ? (boundByScope.get(proj.workspace.scope_id) ?? proj.workspace) : proj.workspace
    await createNewSession({ kind: 'direct_bot', bot_id: botId }, liveWs)
    setActiveView('chat')
  }

  return (
    <section
      data-slot="projects-view"
      aria-label={t('projects.title')}
      className="flex h-full min-w-0 flex-1 flex-col overflow-y-auto bg-[var(--app-main)] px-8 py-6"
    >
      <div className="mx-auto flex w-full max-w-[1000px] flex-col gap-5">
        <header className="flex flex-wrap items-end justify-between gap-3">
          <div>
            <h1 className="text-[19px] font-semibold tracking-[-0.02em] text-ink">{t('projects.title')}</h1>
            <p className="mt-0.5 text-[12.5px] text-ink-2">{t('projects.subtitle')}</p>
          </div>
          <Button
            size="sm"
            variant="default"
            data-projects-safe-clone-btn
            onClick={() => setSafeCloneDialogOpen(true)}
          >
            <Download className="size-3.5" />
            {t('p2b.safeCloneTitle')}
          </Button>
          <div className="flex flex-wrap items-center gap-2">
            {(projects.length > 0 || boundWorkspaces.length > 0) && (
              <div className="relative w-52">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-ink-3" />
                <Input
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  placeholder={t('projects.searchPlaceholder')}
                  aria-label={t('projects.searchPlaceholder')}
                  data-projects-search-input
                  className="h-8 pl-7 text-[12px]"
                />
              </div>
            )}
            <Button
              size="sm"
              variant="primary"
              loading={adding}
              data-projects-add-btn
              onClick={() => void handleAddProject()}
            >
              <Icon name="plus" size={13} />
              {t('projects.addBtn')}
            </Button>
          </div>
        </header>

        {filteredProjects.length === 0 && unsavedBoundWorkspaces.length === 0 && (
          <Empty
            icon="folder"
            title={t('projects.emptyTitle')}
            desc={t('projects.emptyDesc')}
            action={
              <Button size="sm" variant="primary" loading={adding} onClick={() => void handleAddProject()}>
                <Icon name="plus" size={13} />
                {t('projects.addBtn')}
              </Button>
            }
          />
        )}

        {filteredProjects.length > 0 && (
          <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
            {filteredProjects.map((proj) => {
              const isEditing = editingId === proj.project_id
              const botName = proj.default_bot_id
                ? bots.find((b) => b.bot_id === proj.default_bot_id)?.display_name
                : null
              const scopeId = proj.workspace.kind !== 'unbound' ? proj.workspace.scope_id : null
              const liveWs = scopeId ? (boundByScope.get(scopeId) ?? proj.workspace) : proj.workspace
              const wsFallbackName =
                liveWs.kind !== 'unbound'
                  ? readableWorkspaceName(liveWs, t('chat.workspaceBoundLabel'))
                  : t('chat.workspaceBoundLabel')
              const displayTitle = readableWorkspaceDisplayName(proj.display_name, wsFallbackName)
              const liveKind = liveWs.kind === 'git_repo' || liveWs.kind === 'directory' ? liveWs.kind : proj.kind
              const linkedSessionCount = scopeId
                ? sessions.filter((s) => s.workspace.kind !== 'unbound' && s.workspace.scope_id === scopeId).length
                : 0
              const worktreeCount = scopeId ? (worktreesByScope[scopeId]?.length ?? 0) : 0

              return (
                <Card
                  key={proj.project_id}
                  data-project-card={proj.project_id}
                  className="group/proj flex flex-col gap-3 p-4 shadow-[var(--shadow-card)] transition-colors hover:bg-surface/95"
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-2.5">
                      <span className="grid size-8 shrink-0 place-items-center rounded-[var(--r-sm)] bg-inset text-ink-2 ring-1 ring-line-soft">
                        <Icon name={liveKind === 'git_repo' ? 'branch' : 'folder'} size={15} />
                      </span>
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5">
                          <span className="truncate text-[13.5px] font-semibold text-ink">
                            {displayTitle}
                          </span>
                          <Badge variant="neutral">
                            {liveKind === 'git_repo' ? t('projects.kindGit') : t('projects.kindFolder')}
                          </Badge>
                        </div>
                        <div className="mt-0.5 truncate font-mono text-[11px] text-ink-3">
                          {liveWs.kind === 'git_repo' && liveWs.branch
                            ? `${wsFallbackName} · ${liveWs.branch}`
                            : wsFallbackName}
                        </div>
                      </div>
                    </div>

                    <div className="flex shrink-0 items-center gap-1">
                      <IconButton
                        label={proj.pinned ? t('projects.unpin') : t('projects.pin')}
                        size="sm"
                        on={proj.pinned}
                        onClick={() => void updateProject(proj.project_id, proj.rev, { pinned: !proj.pinned })}
                      >
                        {proj.pinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />}
                      </IconButton>
                      <IconButton
                        label={t('projects.editBtn')}
                        size="sm"
                        onClick={() => (isEditing ? setEditingId(null) : startEdit(proj))}
                      >
                        <Icon name="edit" size={13} />
                      </IconButton>
                      <IconButton
                        label={t('projects.removeBtn')}
                        size="sm"
                        data-project-remove-btn={proj.project_id}
                        onClick={() => void removeProject(proj.project_id, proj.rev)}
                      >
                        <Icon name="trash" size={13} />
                      </IconButton>
                    </div>
                  </div>

                  {isEditing ? (
                    <div className="flex flex-col gap-2.5 rounded-[var(--r-sm)] bg-inset p-3">
                      <Input
                        value={nameDraft}
                        onChange={(e) => setNameDraft(e.target.value)}
                        placeholder={t('projects.namePlaceholder')}
                        className="h-8 text-[12.5px]"
                      />
                      <StyledSelect
                        size="sm"
                        value={botDraft}
                        onValueChange={setBotDraft}
                        placeholder={t('projects.defaultBotNone')}
                        options={[
                          { value: '', label: t('projects.defaultBotNone') },
                          ...bots.map((b) => ({ value: b.bot_id, label: b.display_name })),
                        ]}
                      />
                      <Textarea
                        rows={3}
                        value={rulesDraft}
                        onChange={(e) => setRulesDraft(e.target.value)}
                        placeholder={t('projects.rulesPlaceholder')}
                        className="font-mono text-[11.5px]"
                      />
                      <div className="flex justify-end gap-1.5">
                        <Button size="xs" variant="ghost" onClick={() => setEditingId(null)}>
                          {t('common.cancel')}
                        </Button>
                        <Button size="xs" variant="primary" onClick={() => void saveEdit(proj)}>
                          {t('common.save')}
                        </Button>
                      </div>
                    </div>
                  ) : (
                    <>
                      {proj.rules_markdown.trim() && (
                        <p className="line-clamp-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 font-mono text-[11px] text-ink-2">
                          {proj.rules_markdown}
                        </p>
                      )}
                      <div className="mt-auto flex flex-wrap items-center justify-between gap-2 pt-1">
                        <div className="flex flex-wrap items-center gap-2 text-[11.5px] text-ink-3">
                          <span>
                            {botName ? t('projects.defaultBotLabel', { name: botName }) : t('projects.defaultBotNone')}
                          </span>
                          <span className="font-mono tabular-nums" data-project-session-count={linkedSessionCount}>
                            · {t('projects.sessionsCount', { count: linkedSessionCount })}
                          </span>
                          {worktreeCount > 0 && (
                            <span className="font-mono tabular-nums" data-project-worktree-count={worktreeCount}>
                              · {t('projects.worktreesCount', { count: worktreeCount })}
                            </span>
                          )}
                        </div>
                        <div className="flex flex-wrap items-center justify-end gap-1">
                          {scopeId && (
                            <>
                              <Button
                                size="xs"
                                variant="default"
                                data-project-open-builtin-ide={proj.project_id}
                                title={t('projects.openInBuiltinIde')}
                                onClick={() => void openProjectInBuiltinIde(scopeId)}
                              >
                                <Code2 className="size-3 shrink-0" />
                                <span className="min-w-0 truncate">{t('projects.builtinIdeBtn')}</span>
                              </Button>
                              <Button
                                size="xs"
                                variant="ghost"
                                data-project-open-editor={proj.project_id}
                                title={externalEditorLabel}
                                onClick={() => void openProjectInExternalEditor(scopeId)}
                              >
                                <ExternalLink className="size-3 shrink-0" />
                                <span className="min-w-0 truncate">{t('projects.externalEditorBtn')}</span>
                              </Button>
                              <Button
                                size="xs"
                                variant="ghost"
                                data-project-open-terminal={proj.project_id}
                                title={t('projects.openInTerminal')}
                                onClick={() => void openProjectInTerminal(scopeId)}
                              >
                                <Terminal className="size-3 shrink-0" />
                                <span className="min-w-0 truncate">{t('projects.terminalBtn')}</span>
                              </Button>
                            </>
                          )}
                          <Button
                            size="xs"
                            variant="default"
                            data-project-open-chat={proj.project_id}
                            title={t('projects.openChat')}
                            onClick={() => void openChatForProject(proj)}
                          >
                            <Icon name="message" size={12} />
                            <span className="min-w-0 truncate">{t('projects.openChat')}</span>
                          </Button>
                        </div>
                      </div>
                    </>
                  )}
                </Card>
              )
            })}
          </div>
        )}

        {unsavedBoundWorkspaces.length > 0 && (
          <div
            data-slot="bound-workspaces-section"
            className={
              filteredProjects.length > 0
                ? 'flex flex-col gap-3 border-t border-line-soft pt-5'
                : 'flex flex-col gap-3'
            }
          >
            <div>
              <h2 className="text-[14.5px] font-semibold tracking-[-0.01em] text-ink">
                {t('projects.boundWorkspacesTitle')}
              </h2>
              <p className="mt-0.5 text-[12px] text-ink-3">{t('projects.boundWorkspacesDesc')}</p>
            </div>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              {unsavedBoundWorkspaces.map((ws) => {
                const wsName = readableWorkspaceName(ws, t('chat.workspaceBoundLabel'))
                const linkedSessionCount = sessions.filter(
                  (s) => s.workspace.kind !== 'unbound' && s.workspace.scope_id === ws.scope_id,
                ).length
                const worktreeCount = worktreesByScope[ws.scope_id]?.length ?? 0
                return (
                  <Card
                    key={ws.scope_id}
                    data-bound-workspace-row={ws.scope_id}
                    className="flex flex-col gap-3 p-4 shadow-[var(--shadow-card)]"
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2.5">
                        <span className="grid size-8 shrink-0 place-items-center rounded-[var(--r-sm)] bg-inset text-ink-2 ring-1 ring-line-soft">
                          <Icon name={ws.kind === 'git_repo' ? 'branch' : 'folder'} size={15} />
                        </span>
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5">
                            <span className="truncate text-[13.5px] font-semibold text-ink">{wsName}</span>
                            <Badge variant="neutral">
                              {ws.kind === 'git_repo' ? t('projects.kindGit') : t('projects.kindFolder')}
                            </Badge>
                          </div>
                          <div className="mt-0.5 truncate font-mono text-[11px] text-ink-3">
                            {ws.kind === 'git_repo' && ws.branch ? ws.branch : t('projects.kindFolder')}
                            {' · '}
                            {t('projects.sessionsCount', { count: linkedSessionCount })}
                            {worktreeCount > 0 ? ` · ${t('projects.worktreesCount', { count: worktreeCount })}` : ''}
                          </div>
                        </div>
                      </div>
                    </div>

                    <div className="mt-auto flex flex-wrap items-center justify-end gap-1.5 pt-1">
                      <Button
                        size="xs"
                        variant="default"
                        data-project-open-builtin-ide={ws.scope_id}
                        title={t('projects.openInBuiltinIde')}
                        onClick={() => void openProjectInBuiltinIde(ws.scope_id)}
                      >
                        <Code2 className="size-3 shrink-0" />
                        <span className="min-w-0 truncate">{t('projects.builtinIdeBtn')}</span>
                      </Button>
                      <Button
                        size="xs"
                        variant="ghost"
                        data-project-open-editor={ws.scope_id}
                        title={externalEditorLabel}
                        onClick={() => void openProjectInExternalEditor(ws.scope_id)}
                      >
                        <ExternalLink className="size-3 shrink-0" />
                        <span className="min-w-0 truncate">{t('projects.externalEditorBtn')}</span>
                      </Button>
                      <Button
                        size="xs"
                        variant="ghost"
                        data-project-open-terminal={ws.scope_id}
                        title={t('projects.openInTerminal')}
                        onClick={() => void openProjectInTerminal(ws.scope_id)}
                      >
                        <Terminal className="size-3 shrink-0" />
                        <span className="min-w-0 truncate">{t('projects.terminalBtn')}</span>
                      </Button>
                      <Button
                        size="xs"
                        variant="default"
                        data-bound-workspace-open-chat={ws.scope_id}
                        title={t('projects.openChat')}
                        onClick={() => void openChatForWorkspace(ws)}
                      >
                        <Icon name="message" size={12} />
                        <span className="min-w-0 truncate">{t('projects.openChat')}</span>
                      </Button>
                      <Button
                        size="xs"
                        variant="primary"
                        data-bound-workspace-save={ws.scope_id}
                        onClick={() => void saveWorkspaceAsProject(ws)}
                      >
                        <BookmarkPlus className="size-3" />
                        {t('projects.saveAsProject')}
                      </Button>
                      <Button
                        size="xs"
                        variant="ghost"
                        className="text-red-ink"
                        data-bound-workspace-unbind={ws.scope_id}
                        onClick={() => void handleUnbindWorkspace(ws.scope_id)}
                      >
                        <Unlink className="size-3" />
                        {t('projects.unbindWorkspace')}
                      </Button>
                    </div>
                  </Card>
                )
              })}
            </div>
          </div>
        )}

        <WorkspaceSetPanel />
      </div>
      <SafeCloneDialog />
    </section>
  )
}
