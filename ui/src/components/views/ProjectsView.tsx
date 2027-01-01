// Projects Manager View (item:963 Three-Section UX Redesign):
// Sticky 2-row Header + 3-tab Segmented control (Saved / Bound / Multi-Repo Sets) + unified cross-tab search,
// sort, list/grid density toggle, ExpandableIconButton openers, duplicate-name #xxxxxx disambiguation,
// O(S) non-archived session aggregation, and threshold react-virtuoso virtualization (> 40 items).
// Strictly preserves WorkspaceScope safe basename contract (0 physical path leakage) and RemoveProject semantics (#232).
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Virtuoso, VirtuosoGrid } from 'react-virtuoso'
import {
  BookmarkPlus,
  Code2,
  Download,
  ExternalLink,
  LayoutGrid,
  List,
  Pin,
  PinOff,
  Search,
  Terminal,
  Unlink,
  X,
} from 'lucide-react'
import type { ProjectEntry } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { pickPreferredDefaultBot } from '@/stores/streamDeltaCoalescer'
import type { ProjectsActiveTab, ProjectsSortMode } from '@/stores/w3Types'
import { detectRecognizedLinkedWorktree } from '@/stores/ideWorkspaceSlice'
import { EMPTY_WORKSPACE_SETS } from '@/stores/workspaceWorkbenchSlice'
import { formatPreferredEditorName } from '@/lib/projectIdeActions'
import {
  EMPTY_SCOPE_SESSION_STATS,
  buildDuplicateTitleCounts,
  buildSavedProjectFlatRows,
  buildSessionStatsByScope,
  formatRelativeActivityTime,
  formatScopeShortFingerprint,
  matchesBoundWorkspaceSearch,
  matchesSavedProjectSearch,
  matchesWorkspaceSetSearch,
  normalizeProjectTitleKey,
  sortBoundWorkspaceItems,
  sortSavedProjectItems,
  type SavedProjectFlatRow,
  type ScopeSessionStats,
} from '@/lib/projectsModel'
import {
  readableWorkspaceDisplayName,
  readableWorkspaceName,
  type BoundWorkspaceScope,
} from '@/lib/workspaceScope'
import { toastInfo } from '@/toast'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { ExpandableIconButton } from '@/components/ui/expandable-icon-button'
import { Badge } from '@/components/ui/badge'
import { Card } from '@/components/ui/card'
import { Input, Textarea } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { Empty } from '@/components/ui/empty'
import { WorkspaceSetPanel } from './WorkspaceSetPanel'
import { SafeCloneDialog } from './SafeCloneDialog'

const VIRTUALIZE_THRESHOLD = 40
const TEST_DOM_INITIAL_ITEM_COUNT = 24

const VIRTUOSO_LIST_COMPONENTS = {
  Header: () => <div className="h-4" />,
  Footer: () => <div className="h-6" />,
}

interface ResolvedSavedProject {
  project: ProjectEntry
  scopeId: string | null
  liveWs: ProjectEntry['workspace']
  wsFallbackName: string
  displayTitle: string
  liveKind: 'git_repo' | 'directory' | 'plain_folder'
  branch: string | null
  dirtyCount: number
  botName: string | null
  stats: ScopeSessionStats
  activeSessionCount: number
  runningCount: number
  needsYouCount: number
  worktreeCount: number
  recencyMs: number
  pinned: boolean
}

interface ResolvedBoundWorkspace {
  ws: BoundWorkspaceScope
  displayName: string
  branch: string | null
  dirtyCount: number
  stats: ScopeSessionStats
  activeSessionCount: number
  lastActiveAtMs: number
  worktreeCount: number
}

function isTestDomEnv(): boolean {
  return typeof navigator !== 'undefined' && /HappyDOM|jsdom/i.test(navigator.userAgent)
}

export function ProjectsView() {
  const { t, i18n } = useTranslation()
  const projects = useAppStore((s) => s.projects)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const workspaceSets = useAppStore((s) => s.workspaceSets ?? EMPTY_WORKSPACE_SETS)
  const refreshProjects = useAppStore((s) => s.refreshProjects)
  const refreshWorkspaceSets = useAppStore((s) => s.refreshWorkspaceSets)
  const bots = useAppStore((s) => s.bots)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const backends = useAppStore((s) => s.backends)
  const sessions = useAppStore((s) => s.sessions)
  const worktreesByScope = useAppStore((s) => s.worktreesByScope)
  const editingProjectId = useAppStore((s) => s.editingProjectId)
  const setEditingProjectId = useAppStore((s) => s.setEditingProjectId)
  const sidebarProjectFilterScopeId = useAppStore((s) => s.sidebarProjectFilterScopeId)
  const setSidebarProjectFilterScopeId = useAppStore((s) => s.setSidebarProjectFilterScopeId)
  const projectsActiveTab = useAppStore((s) => s.projectsActiveTab)
  const projectsTabUserSelected = useAppStore((s) => s.projectsTabUserSelected)
  const projectsViewMode = useAppStore((s) => s.projectsViewMode)
  const projectsSortMode = useAppStore((s) => s.projectsSortMode)
  const setProjectsActiveTab = useAppStore((s) => s.setProjectsActiveTab)
  const setProjectsViewMode = useAppStore((s) => s.setProjectsViewMode)
  const setProjectsSortMode = useAppStore((s) => s.setProjectsSortMode)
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
  const [nowMs] = useState(() => Date.now())

  useEffect(() => {
    void refreshProjects()
    void refreshWorkspaceSets()
  }, [refreshProjects, refreshWorkspaceSets])

  const boundByScope = useMemo(() => {
    const map = new Map<string, BoundWorkspaceScope>()
    for (const ws of boundWorkspaces) {
      map.set(ws.scope_id, ws)
    }
    return map
  }, [boundWorkspaces])

  const boundScopeNameMap = useMemo(() => {
    const fallbackLabel = t('chat.workspaceBoundLabel')
    const map = new Map<string, string>()
    for (const ws of boundWorkspaces) {
      map.set(ws.scope_id, readableWorkspaceName(ws, fallbackLabel))
    }
    return map
  }, [boundWorkspaces, t])

  const botNameById = useMemo(() => {
    const map = new Map<string, string>()
    for (const bot of bots) {
      map.set(bot.bot_id, bot.display_name)
    }
    return map
  }, [bots])

  const sessionStatsByScope = useMemo(() => buildSessionStatsByScope(sessions), [sessions])

  const allSavedItems = useMemo<ResolvedSavedProject[]>(() => {
    const fallbackLabel = t('chat.workspaceBoundLabel')
    const out: ResolvedSavedProject[] = []
    for (const proj of projects) {
      if (proj.archived) continue
      const scopeId = proj.workspace.kind !== 'unbound' ? proj.workspace.scope_id : null
      const liveWs = scopeId ? (boundByScope.get(scopeId) ?? proj.workspace) : proj.workspace
      const wsFallbackName =
        liveWs.kind !== 'unbound' ? readableWorkspaceName(liveWs, fallbackLabel) : fallbackLabel
      const displayTitle = readableWorkspaceDisplayName(proj.display_name, wsFallbackName)
      const liveKind =
        liveWs.kind === 'git_repo' || liveWs.kind === 'directory' ? liveWs.kind : proj.kind
      const branch = liveWs.kind === 'git_repo' ? (liveWs.branch ?? null) : null
      const dirtyCount = liveWs.kind === 'git_repo' ? liveWs.dirty_count : 0
      const botName = proj.default_bot_id ? (botNameById.get(proj.default_bot_id) ?? null) : null
      const stats = scopeId
        ? (sessionStatsByScope.get(scopeId) ?? EMPTY_SCOPE_SESSION_STATS)
        : EMPTY_SCOPE_SESSION_STATS
      const worktreeCount = scopeId ? (worktreesByScope[scopeId]?.length ?? 0) : 0
      const recencyMs = Math.max(stats.lastActiveAtMs, proj.updated_at_ms)
      out.push({
        project: proj,
        scopeId,
        liveWs,
        wsFallbackName,
        displayTitle,
        liveKind,
        branch,
        dirtyCount,
        botName,
        stats,
        activeSessionCount: stats.activeSessionCount,
        runningCount: stats.runningCount,
        needsYouCount: stats.needsYouCount,
        worktreeCount,
        recencyMs,
        pinned: proj.pinned,
      })
    }
    return out
  }, [projects, boundByScope, botNameById, sessionStatsByScope, worktreesByScope, t])

  const savedScopeIds = useMemo(() => {
    const ids = new Set<string>()
    for (const item of allSavedItems) {
      if (item.scopeId) ids.add(item.scopeId)
    }
    return ids
  }, [allSavedItems])

  const allBoundItems = useMemo<ResolvedBoundWorkspace[]>(() => {
    const fallbackLabel = t('chat.workspaceBoundLabel')
    const out: ResolvedBoundWorkspace[] = []
    for (const ws of boundWorkspaces) {
      if (savedScopeIds.has(ws.scope_id)) continue
      const displayName = readableWorkspaceName(ws, fallbackLabel)
      const branch = ws.kind === 'git_repo' ? (ws.branch ?? null) : null
      const dirtyCount = ws.kind === 'git_repo' ? ws.dirty_count : 0
      const stats = sessionStatsByScope.get(ws.scope_id) ?? EMPTY_SCOPE_SESSION_STATS
      const worktreeCount = worktreesByScope[ws.scope_id]?.length ?? 0
      out.push({
        ws,
        displayName,
        branch,
        dirtyCount,
        stats,
        activeSessionCount: stats.activeSessionCount,
        lastActiveAtMs: stats.lastActiveAtMs,
        worktreeCount,
      })
    }
    return out
  }, [boundWorkspaces, savedScopeIds, sessionStatsByScope, worktreesByScope, t])

  const savedDuplicateCounts = useMemo(
    () => buildDuplicateTitleCounts(allSavedItems.map((i) => i.displayTitle)),
    [allSavedItems],
  )

  const boundDuplicateCounts = useMemo(
    () => buildDuplicateTitleCounts(allBoundItems.map((i) => i.displayName)),
    [allBoundItems],
  )

  const trimmedQuery = searchQuery.trim()
  const hasSearch = trimmedQuery.length > 0

  const filteredSavedItems = useMemo(() => {
    if (!hasSearch) return allSavedItems
    const gitLabel = t('projects.kindGit')
    const folderLabel = t('projects.kindFolder')
    return allSavedItems.filter((item) =>
      matchesSavedProjectSearch(
        {
          displayTitle: item.displayTitle,
          wsFallbackName: item.wsFallbackName,
          branch: item.branch,
          rulesMarkdown: item.project.rules_markdown,
          defaultBotName: item.botName,
          kind: item.liveKind,
          kindLabel: item.liveKind === 'git_repo' ? gitLabel : folderLabel,
          scopeId: item.scopeId,
        },
        trimmedQuery,
      ),
    )
  }, [allSavedItems, hasSearch, trimmedQuery, t])

  const filteredBoundItems = useMemo(() => {
    const matched = !hasSearch
      ? allBoundItems
      : allBoundItems.filter((item) =>
          matchesBoundWorkspaceSearch(
            {
              displayName: item.displayName,
              branch: item.branch,
              kind: item.ws.kind,
              kindLabel: item.ws.kind === 'git_repo' ? t('projects.kindGit') : t('projects.kindFolder'),
              scopeId: item.ws.scope_id,
            },
            trimmedQuery,
          ),
        )
    return sortBoundWorkspaceItems(matched, projectsSortMode)
  }, [allBoundItems, hasSearch, trimmedQuery, projectsSortMode, t])

  const filteredSetsCount = useMemo(() => {
    if (!hasSearch) return workspaceSets.length
    let count = 0
    for (const wsSet of workspaceSets) {
      if (matchesWorkspaceSetSearch(wsSet, boundScopeNameMap, trimmedQuery)) {
        count += 1
      }
    }
    return count
  }, [workspaceSets, boundScopeNameMap, hasSearch, trimmedQuery])

  const savedFlatRows = useMemo<SavedProjectFlatRow<ResolvedSavedProject>[]>(
    () => buildSavedProjectFlatRows(filteredSavedItems, projectsSortMode),
    [filteredSavedItems, projectsSortMode],
  )

  const orderedSavedItemsForGrid = useMemo(() => {
    if (projectsSortMode !== 'recent') {
      return sortSavedProjectItems(filteredSavedItems, projectsSortMode)
    }
    const items: ResolvedSavedProject[] = []
    for (const row of savedFlatRows) {
      if (row.kind === 'item') items.push(row.item)
    }
    return items
  }, [filteredSavedItems, projectsSortMode, savedFlatRows])

  // Auto-land on 'bound' tab on first entry when there are 0 saved projects and >= 1 unsaved bound workspace,
  // without ever overriding explicit user, palette, or sidebar tab selections.
  const effectiveTab: ProjectsActiveTab = editingProjectId
    ? 'saved'
    : !projectsTabUserSelected &&
        projectsActiveTab === 'saved' &&
        allSavedItems.length === 0 &&
        allBoundItems.length > 0
      ? 'bound'
      : projectsActiveTab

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
      if (projectsActiveTab !== 'saved') {
        setProjectsActiveTab('saved')
      }
      setEditingProjectId(null)
    }
  }, [editingProjectId, projectsActiveTab, setProjectsActiveTab, setEditingProjectId])

  useEffect(() => {
    if (!editingId) return
    const escaped =
      typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
        ? CSS.escape(editingId)
        : editingId.replace(/["\\]/g, '\\$&')
    const card = document.querySelector(`[data-project-card="${escaped}"]`)
    if (card && typeof card.scrollIntoView === 'function') {
      card.scrollIntoView({ block: 'nearest' })
    }
  }, [editingId])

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
            default_bot_id: null,
            pinned: false,
          })
        }
      }
    } finally {
      setAdding(false)
    }
  }

  const openChatForWorkspace = async (ws: BoundWorkspaceScope) => {
    const botId =
      pickPreferredDefaultBot(bots, fallbackChains, backends)?.bot_id ??
      bots[0]?.bot_id ??
      'bot-architect'
    await createNewSession({ kind: 'direct_bot', bot_id: botId }, ws)
    setActiveView('chat')
  }

  const saveWorkspaceAsProject = async (ws: BoundWorkspaceScope) => {
    await addProject(ws, {
      display_name: readableWorkspaceName(ws, t('chat.workspaceBoundLabel')),
      default_bot_id: null,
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
    const botId =
      proj.default_bot_id ??
      pickPreferredDefaultBot(bots, fallbackChains, backends)?.bot_id ??
      bots[0]?.bot_id ??
      'bot-architect'
    const liveWs =
      proj.workspace.kind !== 'unbound'
        ? (boundByScope.get(proj.workspace.scope_id) ?? proj.workspace)
        : proj.workspace
    await createNewSession({ kind: 'direct_bot', bot_id: botId }, liveWs)
    setActiveView('chat')
  }

  const tabCounts: Record<ProjectsActiveTab, number> = {
    saved: hasSearch ? filteredSavedItems.length : allSavedItems.length,
    bound: hasSearch ? filteredBoundItems.length : allBoundItems.length,
    sets: hasSearch ? filteredSetsCount : workspaceSets.length,
  }

  const tabLabels: Record<ProjectsActiveTab, string> = {
    saved: t('projects.tabSaved'),
    bound: t('projects.tabBound'),
    sets: t('projects.tabSets'),
  }

  const renderBadgeClass = (count: number) => {
    if (!hasSearch) return 'ml-1 font-mono text-[11px] opacity-75 tabular-nums'
    return count > 0
      ? 'ml-1 font-mono text-[11px] font-medium text-ink tabular-nums'
      : 'ml-1 font-mono text-[11px] text-ink-3 tabular-nums'
  }

  const renderDuplicateFingerprint = (scopeId: string) => {
    const fp = formatScopeShortFingerprint(scopeId)
    return (
      <Tooltip>
        <TooltipTrigger asChild>
          <span
            data-project-fingerprint={fp}
            className="shrink-0 rounded-[var(--r-xs)] bg-inset px-1 py-0.5 font-mono text-[10.5px] text-ink-2 tabular-nums"
          >
            {fp}
          </span>
        </TooltipTrigger>
        <TooltipContent>{t('projects.duplicateFingerprintTooltip')}</TooltipContent>
      </Tooltip>
    )
  }

  const renderEditForm = (proj: ProjectEntry) => (
    <div className="mt-2.5 flex flex-col gap-2.5 rounded-[var(--r-sm)] bg-inset p-3">
      <Input
        value={nameDraft}
        onChange={(e) => setNameDraft(e.target.value)}
        placeholder={t('projects.namePlaceholder')}
        aria-label={t('projects.namePlaceholder')}
        className="h-8 text-[12.5px]"
      />
      <StyledSelect
        size="sm"
        value={botDraft}
        onValueChange={setBotDraft}
        placeholder={t('projects.defaultBotNone')}
        aria-label={t('projects.defaultBotNone')}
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
        aria-label={t('projects.rulesPlaceholder')}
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
  )

  const renderSavedItem = (item: ResolvedSavedProject, density: 'list' | 'grid') => {
    const { project: proj, scopeId, wsFallbackName, displayTitle, liveKind, branch, dirtyCount, botName, stats, worktreeCount, recencyMs } = item
    const isEditing = editingId === proj.project_id
    const isDuplicate = (savedDuplicateCounts.get(normalizeProjectTitleKey(displayTitle)) ?? 0) > 1
    const showOriginalWsName =
      wsFallbackName.trim().toLowerCase() !== displayTitle.trim().toLowerCase()
    const relTime = formatRelativeActivityTime(recencyMs, nowMs, i18n.language)

    const subtitleParts: string[] = []
    if (showOriginalWsName) subtitleParts.push(wsFallbackName)
    if (branch) subtitleParts.push(branch)
    const subtitleTitle = [
      ...subtitleParts,
      dirtyCount > 0 ? t('projects.dirtyCount', { count: dirtyCount }) : null,
      botName ? t('projects.defaultBotLabel', { name: botName }) : t('projects.defaultBotNone'),
      t('projects.sessionsCount', { count: stats.activeSessionCount }),
      worktreeCount > 0 ? t('projects.worktreesCount', { count: worktreeCount }) : null,
      relTime,
    ]
      .filter(Boolean)
      .join(' · ')

    const iconActions = (
      <div className="flex shrink-0 items-center gap-0.5">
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
    )

    const openerActions = (
      <div className="flex shrink-0 flex-wrap items-center justify-end gap-1">
        {scopeId && (
          <>
            <ExpandableIconButton
              size="xs"
              variant="ghost"
              label={t('projects.builtinIdeBtn')}
              title={t('projects.openInBuiltinIde')}
              icon={<Code2 className="size-3" />}
              data-project-open-builtin-ide={proj.project_id}
              onClick={() => void openProjectInBuiltinIde(scopeId)}
            />
            <ExpandableIconButton
              size="xs"
              variant="ghost"
              label={t('projects.externalEditorBtn')}
              title={externalEditorLabel}
              icon={<ExternalLink className="size-3" />}
              data-project-open-editor={proj.project_id}
              onClick={() => void openProjectInExternalEditor(scopeId)}
            />
            <ExpandableIconButton
              size="xs"
              variant="ghost"
              label={t('projects.terminalBtn')}
              title={t('projects.openInTerminal')}
              icon={<Terminal className="size-3" />}
              data-project-open-terminal={proj.project_id}
              onClick={() => void openProjectInTerminal(scopeId)}
            />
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
    )

    if (density === 'grid') {
      return (
        <Card
          key={proj.project_id}
          data-project-card={proj.project_id}
          className="group/proj flex h-full flex-col gap-2.5 p-3.5 shadow-[var(--shadow-card)] transition-colors hover:border-line"
        >
          <div className="flex items-start justify-between gap-2">
            <div className="flex min-w-0 flex-1 items-center gap-2">
              <span className="grid size-7 shrink-0 place-items-center rounded-[var(--r-sm)] bg-inset text-ink-2 ring-1 ring-line-soft">
                <Icon name={liveKind === 'git_repo' ? 'branch' : 'folder'} size={14} />
              </span>
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5">
                  <span className="truncate text-[13.5px] font-medium text-ink" title={displayTitle}>
                    {displayTitle}
                  </span>
                  {proj.pinned && (
                    <Pin className="size-3 shrink-0 text-ink-3" aria-label={t('projects.pinned')} />
                  )}
                  {stats.runningCount > 0 && (
                    <span
                      data-project-running-dot
                      className="size-1.5 shrink-0 rounded-full bg-accent-strong"
                      title={t('projects.runningSessionsTitle', { count: stats.runningCount })}
                    />
                  )}
                  {stats.needsYouCount > 0 && (
                    <span
                      data-project-needs-you-dot
                      className="size-1.5 shrink-0 rounded-full bg-orange"
                      title={t('projects.needsYouSessionsTitle', { count: stats.needsYouCount })}
                    />
                  )}
                  <Badge variant="neutral" className="shrink-0">
                    {liveKind === 'git_repo' ? t('projects.kindGit') : t('projects.kindFolder')}
                  </Badge>
                </div>
                <div
                  className="mt-0.5 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-[11px] text-ink-3"
                  title={subtitleTitle}
                >
                  {showOriginalWsName && <span className="truncate font-mono">{wsFallbackName}</span>}
                  {isDuplicate && scopeId && renderDuplicateFingerprint(scopeId)}
                  {branch && <span className="truncate font-mono">{branch}</span>}
                  {dirtyCount > 0 && (
                    <span data-project-dirty-count={dirtyCount} className="shrink-0 text-ink-2 tabular-nums">
                      · {t('projects.dirtyCount', { count: dirtyCount })}
                    </span>
                  )}
                </div>
              </div>
            </div>
            {iconActions}
          </div>

          {isEditing ? (
            renderEditForm(proj)
          ) : (
            <>
              {proj.rules_markdown.trim() && (
                <p
                  className="line-clamp-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-1.5 font-mono text-[11px] text-ink-2"
                  title={proj.rules_markdown}
                >
                  {proj.rules_markdown}
                </p>
              )}
              <div className="mt-auto flex flex-wrap items-center justify-between gap-2 pt-0.5">
                <div className="flex min-w-0 flex-wrap items-center gap-1.5 text-[11px] text-ink-3">
                  <span className="truncate" title={botName ? t('projects.defaultBotLabel', { name: botName }) : t('projects.defaultBotNone')}>
                    {botName ? t('projects.defaultBotLabel', { name: botName }) : t('projects.defaultBotNone')}
                  </span>
                  <span className="shrink-0 font-mono tabular-nums" data-project-session-count={stats.activeSessionCount}>
                    · {t('projects.sessionsCount', { count: stats.activeSessionCount })}
                  </span>
                  {worktreeCount > 0 && (
                    <span className="shrink-0 font-mono tabular-nums" data-project-worktree-count={worktreeCount}>
                      · {t('projects.worktreesCount', { count: worktreeCount })}
                    </span>
                  )}
                  {relTime && <span className="shrink-0 tabular-nums">· {relTime}</span>}
                </div>
                {openerActions}
              </div>
            </>
          )}
        </Card>
      )
    }

    // Compact list row (default density: min-h 52px, single horizontal bar on wide screens, wraps cleanly < 560px)
    return (
      <div
        key={proj.project_id}
        data-project-card={proj.project_id}
        className="group/proj flex min-h-[52px] flex-col justify-center rounded-[var(--r-card)] border border-line-soft bg-surface px-3.5 py-2.5 transition-colors hover:border-line"
      >
        <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-2 @[560px]:flex-nowrap">
          <div className="flex min-w-0 flex-1 items-center gap-2.5">
            <span className="grid size-7 shrink-0 place-items-center rounded-[var(--r-sm)] bg-inset text-ink-2 ring-1 ring-line-soft">
              <Icon name={liveKind === 'git_repo' ? 'branch' : 'folder'} size={14} />
            </span>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5">
                <span className="truncate text-[13.5px] font-medium text-ink" title={displayTitle}>
                  {displayTitle}
                </span>
                {proj.pinned && (
                  <Pin className="size-3 shrink-0 text-ink-3" aria-label={t('projects.pinned')} />
                )}
                {stats.runningCount > 0 && (
                  <span
                    data-project-running-dot
                    className="size-1.5 shrink-0 rounded-full bg-accent-strong"
                    title={t('projects.runningSessionsTitle', { count: stats.runningCount })}
                  />
                )}
                {stats.needsYouCount > 0 && (
                  <span
                    data-project-needs-you-dot
                    className="size-1.5 shrink-0 rounded-full bg-orange"
                    title={t('projects.needsYouSessionsTitle', { count: stats.needsYouCount })}
                  />
                )}
                {liveKind !== 'git_repo' ? (
                  <Badge variant="neutral" className="shrink-0">
                    {t('projects.kindFolder')}
                  </Badge>
                ) : (
                  <Badge variant="neutral" className="hidden shrink-0 @[560px]:inline-flex">
                    {t('projects.kindGit')}
                  </Badge>
                )}
              </div>
              <div
                className="mt-0.5 flex min-w-0 items-center gap-1.5 truncate text-[11.5px] text-ink-3"
                title={subtitleTitle}
              >
                {showOriginalWsName && (
                  <span className="truncate font-mono text-ink-2">{wsFallbackName}</span>
                )}
                {isDuplicate && scopeId && renderDuplicateFingerprint(scopeId)}
                {branch && <span className="truncate font-mono">{branch}</span>}
                {dirtyCount > 0 && (
                  <span data-project-dirty-count={dirtyCount} className="shrink-0 text-ink-2 tabular-nums">
                    · {t('projects.dirtyCount', { count: dirtyCount })}
                  </span>
                )}
                <span className="hidden truncate @[680px]:inline">
                  {branch || showOriginalWsName || isDuplicate ? '· ' : ''}
                  {botName ? t('projects.defaultBotLabel', { name: botName }) : t('projects.defaultBotNone')}
                </span>
                <span
                  className="shrink-0 font-mono tabular-nums"
                  data-project-session-count={stats.activeSessionCount}
                >
                  · {t('projects.sessionsCount', { count: stats.activeSessionCount })}
                </span>
                {worktreeCount > 0 && (
                  <span
                    className="hidden shrink-0 font-mono tabular-nums @[560px]:inline"
                    data-project-worktree-count={worktreeCount}
                  >
                    · {t('projects.worktreesCount', { count: worktreeCount })}
                  </span>
                )}
                {relTime && <span className="hidden shrink-0 tabular-nums @[820px]:inline">· {relTime}</span>}
              </div>
              {!isEditing && proj.rules_markdown.trim() && (
                <p
                  className="mt-0.5 truncate font-mono text-[11px] text-ink-3"
                  title={proj.rules_markdown}
                >
                  {proj.rules_markdown}
                </p>
              )}
            </div>
          </div>

          <div className="flex w-full shrink-0 items-center justify-end gap-1.5 sm:w-auto">
            {openerActions}
            {iconActions}
          </div>
        </div>

        {isEditing && renderEditForm(proj)}
      </div>
    )
  }

  const renderBoundItem = (item: ResolvedBoundWorkspace, density: 'list' | 'grid') => {
    const { ws, displayName, branch, dirtyCount, stats, worktreeCount } = item
    const isDuplicate = (boundDuplicateCounts.get(normalizeProjectTitleKey(displayName)) ?? 0) > 1
    const relTime = formatRelativeActivityTime(stats.lastActiveAtMs, nowMs, i18n.language)

    const subtitleTitle = [
      branch ?? t('projects.kindFolder'),
      dirtyCount > 0 ? t('projects.dirtyCount', { count: dirtyCount }) : null,
      t('projects.sessionsCount', { count: stats.activeSessionCount }),
      worktreeCount > 0 ? t('projects.worktreesCount', { count: worktreeCount }) : null,
      relTime,
    ]
      .filter(Boolean)
      .join(' · ')

    const boundActions = (
      <div className="flex shrink-0 flex-wrap items-center justify-end gap-1">
        <ExpandableIconButton
          size="xs"
          variant="ghost"
          label={t('projects.builtinIdeBtn')}
          title={t('projects.openInBuiltinIde')}
          icon={<Code2 className="size-3" />}
          data-project-open-builtin-ide={ws.scope_id}
          onClick={() => void openProjectInBuiltinIde(ws.scope_id)}
        />
        <ExpandableIconButton
          size="xs"
          variant="ghost"
          label={t('projects.externalEditorBtn')}
          title={externalEditorLabel}
          icon={<ExternalLink className="size-3" />}
          data-project-open-editor={ws.scope_id}
          onClick={() => void openProjectInExternalEditor(ws.scope_id)}
        />
        <ExpandableIconButton
          size="xs"
          variant="ghost"
          label={t('projects.terminalBtn')}
          title={t('projects.openInTerminal')}
          icon={<Terminal className="size-3" />}
          data-project-open-terminal={ws.scope_id}
          onClick={() => void openProjectInTerminal(ws.scope_id)}
        />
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
          <span className="min-w-0 truncate">{t('projects.saveAsProject')}</span>
        </Button>
        <IconButton
          label={t('projects.unbindWorkspace')}
          size="sm"
          className="text-red-ink"
          data-bound-workspace-unbind={ws.scope_id}
          onClick={() => void handleUnbindWorkspace(ws.scope_id)}
        >
          <Unlink className="size-3.5" />
        </IconButton>
      </div>
    )

    if (density === 'grid') {
      return (
        <Card
          key={ws.scope_id}
          data-bound-workspace-row={ws.scope_id}
          className="flex h-full flex-col gap-2.5 p-3.5 shadow-[var(--shadow-card)] transition-colors hover:border-line"
        >
          <div className="flex items-start gap-2">
            <span className="grid size-7 shrink-0 place-items-center rounded-[var(--r-sm)] bg-inset text-ink-2 ring-1 ring-line-soft">
              <Icon name={ws.kind === 'git_repo' ? 'branch' : 'folder'} size={14} />
            </span>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5">
                <span className="truncate text-[13.5px] font-medium text-ink" title={displayName}>
                  {displayName}
                </span>
                {stats.runningCount > 0 && (
                  <span
                    data-project-running-dot
                    className="size-1.5 shrink-0 rounded-full bg-accent-strong"
                    title={t('projects.runningSessionsTitle', { count: stats.runningCount })}
                  />
                )}
                {stats.needsYouCount > 0 && (
                  <span
                    data-project-needs-you-dot
                    className="size-1.5 shrink-0 rounded-full bg-orange"
                    title={t('projects.needsYouSessionsTitle', { count: stats.needsYouCount })}
                  />
                )}
                <Badge variant="neutral" className="shrink-0">
                  {ws.kind === 'git_repo' ? t('projects.kindGit') : t('projects.kindFolder')}
                </Badge>
              </div>
              <div
                className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[11px] text-ink-3"
                title={subtitleTitle}
              >
                {isDuplicate && renderDuplicateFingerprint(ws.scope_id)}
                <span className="truncate font-mono">{branch ?? t('projects.kindFolder')}</span>
                {dirtyCount > 0 && (
                  <span data-project-dirty-count={dirtyCount} className="shrink-0 text-ink-2 tabular-nums">
                    · {t('projects.dirtyCount', { count: dirtyCount })}
                  </span>
                )}
                <span className="shrink-0 font-mono tabular-nums" data-project-session-count={stats.activeSessionCount}>
                  · {t('projects.sessionsCount', { count: stats.activeSessionCount })}
                </span>
                {worktreeCount > 0 && (
                  <span className="shrink-0 font-mono tabular-nums" data-project-worktree-count={worktreeCount}>
                    · {t('projects.worktreesCount', { count: worktreeCount })}
                  </span>
                )}
                {relTime && <span className="shrink-0 tabular-nums">· {relTime}</span>}
              </div>
            </div>
          </div>
          <div className="mt-auto pt-0.5">{boundActions}</div>
        </Card>
      )
    }

    return (
      <div
        key={ws.scope_id}
        data-bound-workspace-row={ws.scope_id}
        className="flex min-h-[52px] flex-wrap items-center justify-between gap-x-3 gap-y-2 rounded-[var(--r-card)] border border-line-soft bg-surface px-3.5 py-2.5 transition-colors hover:border-line @[560px]:flex-nowrap"
      >
        <div className="flex min-w-0 flex-1 items-center gap-2.5">
          <span className="grid size-7 shrink-0 place-items-center rounded-[var(--r-sm)] bg-inset text-ink-2 ring-1 ring-line-soft">
            <Icon name={ws.kind === 'git_repo' ? 'branch' : 'folder'} size={14} />
          </span>
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-1.5">
              <span className="truncate text-[13.5px] font-medium text-ink" title={displayName}>
                {displayName}
              </span>
              {stats.runningCount > 0 && (
                <span
                  data-project-running-dot
                  className="size-1.5 shrink-0 rounded-full bg-accent-strong"
                  title={t('projects.runningSessionsTitle', { count: stats.runningCount })}
                />
              )}
              {stats.needsYouCount > 0 && (
                <span
                  data-project-needs-you-dot
                  className="size-1.5 shrink-0 rounded-full bg-orange"
                  title={t('projects.needsYouSessionsTitle', { count: stats.needsYouCount })}
                />
              )}
              {ws.kind !== 'git_repo' ? (
                <Badge variant="neutral" className="shrink-0">
                  {t('projects.kindFolder')}
                </Badge>
              ) : (
                <Badge variant="neutral" className="hidden shrink-0 @[560px]:inline-flex">
                  {t('projects.kindGit')}
                </Badge>
              )}
            </div>
            <div
              className="mt-0.5 flex min-w-0 items-center gap-1.5 truncate text-[11.5px] text-ink-3"
              title={subtitleTitle}
            >
              {isDuplicate && renderDuplicateFingerprint(ws.scope_id)}
              <span className="truncate font-mono">{branch ?? t('projects.kindFolder')}</span>
              {dirtyCount > 0 && (
                <span data-project-dirty-count={dirtyCount} className="shrink-0 text-ink-2 tabular-nums">
                  · {t('projects.dirtyCount', { count: dirtyCount })}
                </span>
              )}
              <span className="shrink-0 font-mono tabular-nums" data-project-session-count={stats.activeSessionCount}>
                · {t('projects.sessionsCount', { count: stats.activeSessionCount })}
              </span>
              {worktreeCount > 0 && (
                <span className="hidden shrink-0 font-mono tabular-nums @[560px]:inline" data-project-worktree-count={worktreeCount}>
                  · {t('projects.worktreesCount', { count: worktreeCount })}
                </span>
              )}
              {relTime && <span className="hidden shrink-0 tabular-nums @[820px]:inline">· {relTime}</span>}
            </div>
          </div>
        </div>
        <div className="flex w-full shrink-0 justify-end @[560px]:w-auto">{boundActions}</div>
      </div>
    )
  }

  const renderGroupHeader = (group: 'pinned_active' | 'all', count: number) => (
    <div
      key={`hdr-${group}`}
      data-projects-group-header={group}
      className="flex items-center justify-between px-0.5 pt-2 pb-1 text-[11.5px] font-medium text-ink-3 first:pt-0"
    >
      <span>
        {group === 'pinned_active'
          ? t('projects.groupPinnedActive', { count })
          : t('projects.groupAll', { count })}
      </span>
    </div>
  )

  const renderSearchEmptyState = () => {
    const otherTabs = (['saved', 'bound', 'sets'] as const).filter(
      (tab) => tab !== effectiveTab && tabCounts[tab] > 0,
    )
    return (
      <div className="h-full overflow-y-auto px-6 py-8 sm:px-8">
        <div
          data-projects-search-empty
          className="mx-auto flex w-full max-w-[540px] flex-col items-center rounded-[var(--r-card)] border border-line-soft bg-surface px-6 py-8 text-center"
        >
          <span className="mb-3 grid size-10 place-items-center rounded-[var(--r-sm)] bg-canvas text-ink-2 shadow-[inset_0_0_0_1px_var(--line)]">
            <Search className="size-4" />
          </span>
          <div className="text-[14px] font-semibold text-ink">
            {t('projects.searchEmptyTitle', { query: trimmedQuery })}
          </div>
          <p className="mt-1 text-[12.5px] text-ink-3">{t('projects.searchEmptyDesc')}</p>
          <div className="mt-4 flex flex-wrap items-center justify-center gap-2">
            <Button
              size="xs"
              variant="default"
              data-projects-search-empty-clear
              onClick={() => setSearchQuery('')}
            >
              {t('projects.clearSearch')}
            </Button>
            {otherTabs.map((tab) => (
              <Button
                key={tab}
                size="xs"
                variant="primary"
                data-projects-search-jump={tab}
                onClick={() => setProjectsActiveTab(tab)}
              >
                {t('projects.searchMatchInTab', { tab: tabLabels[tab], count: tabCounts[tab] })}
              </Button>
            ))}
          </div>
        </div>
      </div>
    )
  }

  const renderSavedTabContent = () => {
    if (hasSearch && filteredSavedItems.length === 0) {
      return renderSearchEmptyState()
    }
    if (allSavedItems.length === 0) {
      return (
        <div className="h-full overflow-y-auto px-6 py-6 sm:px-8">
          <div className="mx-auto w-full max-w-[1040px]">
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
          </div>
        </div>
      )
    }

    const useVirt = filteredSavedItems.length > VIRTUALIZE_THRESHOLD && editingId === null
    const testDom = isTestDomEnv()

    if (projectsViewMode === 'grid') {
      if (useVirt) {
        return (
          <div data-projects-virtualized="grid" className="flex h-full min-h-0 flex-1 flex-col">
            <VirtuosoGrid
              data={orderedSavedItemsForGrid}
              overscan={240}
              style={{ height: '100%' }}
              {...(testDom
                ? { initialItemCount: Math.min(orderedSavedItemsForGrid.length, TEST_DOM_INITIAL_ITEM_COUNT) }
                : {})}
              computeItemKey={(_, item) => item.project.project_id}
              listClassName="mx-auto grid w-full max-w-[1040px] grid-cols-1 gap-2.5 px-6 py-4 sm:px-8 lg:grid-cols-2"
              itemClassName="min-w-0"
              itemContent={(_, item) => renderSavedItem(item, 'grid')}
            />
          </div>
        )
      }

      const hasGroups = savedFlatRows.some((r) => r.kind === 'group_header')
      if (!hasGroups) {
        return (
          <div className="h-full overflow-y-auto px-6 py-4 sm:px-8">
            <div className="mx-auto grid w-full max-w-[1040px] grid-cols-1 gap-2.5 lg:grid-cols-2">
              {orderedSavedItemsForGrid.map((item) => renderSavedItem(item, 'grid'))}
            </div>
          </div>
        )
      }

      const sections: Array<{ group: 'pinned_active' | 'all'; count: number; items: ResolvedSavedProject[] }> = []
      for (const row of savedFlatRows) {
        if (row.kind === 'group_header') {
          sections.push({ group: row.group, count: row.count, items: [] })
        } else if (sections.length > 0) {
          sections[sections.length - 1]!.items.push(row.item)
        }
      }

      return (
        <div className="h-full overflow-y-auto px-6 py-4 sm:px-8">
          <div className="mx-auto flex w-full max-w-[1040px] flex-col gap-3">
            {sections.map((sec) => (
              <div key={sec.group} className="flex flex-col gap-2">
                {renderGroupHeader(sec.group, sec.count)}
                <div className="grid grid-cols-1 gap-2.5 lg:grid-cols-2">
                  {sec.items.map((item) => renderSavedItem(item, 'grid'))}
                </div>
              </div>
            ))}
          </div>
        </div>
      )
    }

    // List density
    if (useVirt) {
      return (
        <div data-projects-virtualized="list" className="flex h-full min-h-0 flex-1 flex-col">
          <Virtuoso
            data={savedFlatRows}
            defaultItemHeight={58}
            overscan={240}
            style={{ height: '100%' }}
            {...(testDom
              ? { initialItemCount: Math.min(savedFlatRows.length, TEST_DOM_INITIAL_ITEM_COUNT) }
              : {})}
            computeItemKey={(_, row) =>
              row.kind === 'group_header' ? `hdr-${row.group}` : row.item.project.project_id
            }
            components={VIRTUOSO_LIST_COMPONENTS}
            itemContent={(_, row) => (
              <div className="mx-auto w-full max-w-[1040px] px-6 pb-2 sm:px-8">
                {row.kind === 'group_header'
                  ? renderGroupHeader(row.group, row.count)
                  : renderSavedItem(row.item, 'list')}
              </div>
            )}
          />
        </div>
      )
    }

    return (
      <div className="h-full overflow-y-auto px-6 py-4 sm:px-8">
        <div className="mx-auto flex w-full max-w-[1040px] flex-col gap-2">
          {savedFlatRows.map((row) =>
            row.kind === 'group_header'
              ? renderGroupHeader(row.group, row.count)
              : renderSavedItem(row.item, 'list'),
          )}
        </div>
      </div>
    )
  }

  const renderBoundTabContent = () => {
    if (hasSearch && filteredBoundItems.length === 0) {
      return renderSearchEmptyState()
    }
    if (allBoundItems.length === 0) {
      return (
        <div className="h-full overflow-y-auto px-6 py-6 sm:px-8">
          <div className="mx-auto w-full max-w-[1040px]">
            <Empty
              icon="folder"
              title={t('projects.boundEmptyTitle')}
              desc={t('projects.boundWorkspacesDesc')}
              action={
                <Button size="sm" variant="primary" loading={adding} onClick={() => void handleAddProject()}>
                  <Icon name="plus" size={13} />
                  {t('projects.addBtn')}
                </Button>
              }
            />
          </div>
        </div>
      )
    }

    const useVirt = filteredBoundItems.length > VIRTUALIZE_THRESHOLD
    const testDom = isTestDomEnv()

    if (projectsViewMode === 'grid') {
      if (useVirt) {
        return (
          <div
            data-slot="bound-workspaces-section"
            data-projects-virtualized="grid"
            className="flex h-full min-h-0 flex-1 flex-col"
          >
            <VirtuosoGrid
              data={filteredBoundItems}
              overscan={240}
              style={{ height: '100%' }}
              {...(testDom
                ? { initialItemCount: Math.min(filteredBoundItems.length, TEST_DOM_INITIAL_ITEM_COUNT) }
                : {})}
              computeItemKey={(_, item) => item.ws.scope_id}
              listClassName="mx-auto grid w-full max-w-[1040px] grid-cols-1 gap-2.5 px-6 py-4 sm:px-8 lg:grid-cols-2"
              itemClassName="min-w-0"
              itemContent={(_, item) => renderBoundItem(item, 'grid')}
            />
          </div>
        )
      }

      return (
        <div
          data-slot="bound-workspaces-section"
          className="h-full overflow-y-auto px-6 py-4 sm:px-8"
        >
          <div className="mx-auto flex w-full max-w-[1040px] flex-col gap-3">
            <p className="text-[12px] text-ink-3">{t('projects.boundWorkspacesDesc')}</p>
            <div className="grid grid-cols-1 gap-2.5 lg:grid-cols-2">
              {filteredBoundItems.map((item) => renderBoundItem(item, 'grid'))}
            </div>
          </div>
        </div>
      )
    }

    if (useVirt) {
      return (
        <div
          data-slot="bound-workspaces-section"
          data-projects-virtualized="list"
          className="flex h-full min-h-0 flex-1 flex-col"
        >
          <Virtuoso
            data={filteredBoundItems}
            defaultItemHeight={58}
            overscan={240}
            style={{ height: '100%' }}
            {...(testDom
              ? { initialItemCount: Math.min(filteredBoundItems.length, TEST_DOM_INITIAL_ITEM_COUNT) }
              : {})}
            computeItemKey={(_, item) => item.ws.scope_id}
            components={VIRTUOSO_LIST_COMPONENTS}
            itemContent={(_, item) => (
              <div className="mx-auto w-full max-w-[1040px] px-6 pb-2 sm:px-8">
                {renderBoundItem(item, 'list')}
              </div>
            )}
          />
        </div>
      )
    }

    return (
      <div
        data-slot="bound-workspaces-section"
        className="h-full overflow-y-auto px-6 py-4 sm:px-8"
      >
        <div className="mx-auto flex w-full max-w-[1040px] flex-col gap-2">
          <p className="pb-1 text-[12px] text-ink-3">{t('projects.boundWorkspacesDesc')}</p>
          {filteredBoundItems.map((item) => renderBoundItem(item, 'list'))}
        </div>
      </div>
    )
  }

  const renderSetsTabContent = () => {
    if (hasSearch && filteredSetsCount === 0) {
      return renderSearchEmptyState()
    }
    return (
      <div className="h-full overflow-y-auto px-6 py-4 sm:px-8">
        <div className="mx-auto w-full max-w-[1040px]">
          <WorkspaceSetPanel searchQuery={searchQuery} collapsibleCreateForm />
        </div>
      </div>
    )
  }

  return (
    <div
      data-slot="projects-view"
      className="@container flex h-full min-w-0 flex-1 flex-col overflow-hidden bg-[var(--app-main)]"
    >
      <header className="shrink-0 border-b border-line-soft bg-[var(--app-main)] px-6 py-4 sm:px-8">
        <div className="mx-auto flex w-full max-w-[1040px] flex-col gap-3">
          {/* Row 1: Title + Subtitle (hidden < 640px) | Grouped Safe Clone + Add Project */}
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="min-w-0">
              <h1 className="text-[19px] font-semibold tracking-[-0.02em] text-ink">
                {t('projects.title')}
              </h1>
              <p className="mt-0.5 hidden truncate text-[12.5px] text-ink-2 sm:block">
                {t('projects.subtitle')}
              </p>
            </div>
            <div className="flex shrink-0 items-center gap-2">
              <Button
                size="sm"
                variant="default"
                data-projects-safe-clone-btn
                onClick={() => setSafeCloneDialogOpen(true)}
              >
                <Download className="size-3.5" />
                {t('p2b.safeCloneTitle')}
              </Button>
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
          </div>

          {/* Row 2: 3-Tab Segmented + Persistent Search / Sort / Density Toolbar */}
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Segmented
              value={effectiveTab}
              onValueChange={(v) => setProjectsActiveTab(v as ProjectsActiveTab)}
              aria-label={t('projects.title')}
            >
              <SegmentedItem value="saved" data-projects-tab="saved">
                <span className="truncate">{t('projects.tabSaved')}</span>
                <span data-projects-tab-count={tabCounts.saved} className={renderBadgeClass(tabCounts.saved)}>
                  {tabCounts.saved}
                </span>
              </SegmentedItem>
              <SegmentedItem value="bound" data-projects-tab="bound">
                <span className="truncate">{t('projects.tabBound')}</span>
                <span data-projects-tab-count={tabCounts.bound} className={renderBadgeClass(tabCounts.bound)}>
                  {tabCounts.bound}
                </span>
              </SegmentedItem>
              <SegmentedItem value="sets" data-projects-tab="sets">
                <span className="truncate">{t('projects.tabSets')}</span>
                <span data-projects-tab-count={tabCounts.sets} className={renderBadgeClass(tabCounts.sets)}>
                  {tabCounts.sets}
                </span>
              </SegmentedItem>
            </Segmented>

            <div className="flex min-w-0 flex-1 flex-wrap items-center justify-end gap-1.5 sm:flex-initial">
              <div className="relative min-w-[160px] flex-1 sm:w-56 sm:flex-initial">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-ink-3" />
                <Input
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Escape' && searchQuery) {
                      e.preventDefault()
                      setSearchQuery('')
                    }
                  }}
                  placeholder={t('projects.searchPlaceholder')}
                  aria-label={t('projects.searchPlaceholder')}
                  data-projects-search-input
                  className="h-7 pr-7 pl-7 text-[12px]"
                />
                {searchQuery.length > 0 && (
                  <button
                    type="button"
                    data-projects-search-clear
                    aria-label={t('projects.clearSearch')}
                    onClick={() => setSearchQuery('')}
                    className="hx-focus absolute top-1/2 right-1.5 grid size-4 -translate-y-1/2 cursor-pointer place-items-center rounded text-ink-3 hover:bg-hover hover:text-ink"
                  >
                    <X className="size-3" />
                  </button>
                )}
              </div>

              {effectiveTab !== 'sets' && (
                <>
                  <StyledSelect
                    size="xs"
                    value={projectsSortMode}
                    onValueChange={(v) => setProjectsSortMode(v as ProjectsSortMode)}
                    data-projects-sort-select
                    aria-label={t('projects.sortLabel')}
                    className="w-[116px] shrink-0"
                    options={[
                      { value: 'recent', label: t('projects.sortRecent') },
                      { value: 'name', label: t('projects.sortName') },
                      { value: 'sessions', label: t('projects.sortSessions') },
                    ]}
                  />
                  <div className="flex shrink-0 items-center gap-0.5 rounded-[var(--r-sm)] bg-canvas p-0.5 shadow-[inset_0_0_0_1px_var(--line-soft)]">
                    <IconButton
                      size="sm"
                      label={t('projects.viewList')}
                      on={projectsViewMode === 'list'}
                      data-projects-view-mode="list"
                      onClick={() => setProjectsViewMode('list')}
                    >
                      <List className="size-3.5" />
                    </IconButton>
                    <IconButton
                      size="sm"
                      label={t('projects.viewGrid')}
                      on={projectsViewMode === 'grid'}
                      data-projects-view-mode="grid"
                      onClick={() => setProjectsViewMode('grid')}
                    >
                      <LayoutGrid className="size-3.5" />
                    </IconButton>
                  </div>
                </>
              )}
            </div>
          </div>
        </div>
      </header>

      <div className="min-h-0 flex-1 overflow-hidden">
        {effectiveTab === 'saved' && renderSavedTabContent()}
        {effectiveTab === 'bound' && renderBoundTabContent()}
        {effectiveTab === 'sets' && renderSetsTabContent()}
      </div>

      <SafeCloneDialog />
    </div>
  )
}
