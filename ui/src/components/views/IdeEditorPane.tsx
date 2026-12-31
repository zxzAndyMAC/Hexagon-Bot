// V38-UI-IDE-CM6 Built-in Project IDE Editor Pane:
// - Lazy CodeMirror 6 editor (IdeCodeSurface) & lazy @codemirror/merge Diff surface (IdeDiffSurface)
// - Resizable file tree via <ResizeHandle /> (160-420px, snap 110, double-click 220, localStorage persisted)
// - Persistent top-left Collapse/Expand button (⇧⌘E), one-click Diff toggle (⌥⌘D), 24px IdeStatusBar
// - Tree toolbar, D37 context menu, inline create/rename, native two-step system Trash, two-stage Finder Drag-In
// - Preserves Markdown Preview|Source dual mode, INV-ADE-27 CAS conflict recovery, and INV-V38-KEY-01 focus scope.
import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  ChevronsDownUp, Code2, Copy, ExternalLink, Eye, FilePlus, Folder, FolderKey, FolderOpen,
  FolderPlus, GitCompareArrows, MessageSquareQuote, PanelLeftClose, PanelLeftOpen, RefreshCw,
  RotateCcw, Save, Search, Terminal, X,
} from 'lucide-react'
import type {
  CommitDroppedImportRequest,
  StageDroppedImportResult,
  TrashInspectResult,
  WorkspaceEntryKind,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { computeWorkspaceCheckoutSig, readExplicitStoredIdeTreeCollapsed } from '@/stores/ideWorkspaceSlice'
import { selectGitSearchBucket } from '@/stores/gitSearchSlice'
import { deriveWorkspaceTurnActivityState } from '@/stores/workspaceWorkbenchSlice'
import { bindingFor, formatBinding, isComposingEvent, isIdeWorkbenchSearchFocus, isMac, matches } from '@/keymap'
import { formatBytes } from '@/lib/formatBytes'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { inferIdeLanguageInfo, isMarkdownPath } from '@/lib/codeHighlight'
import { filterRepoMapMentionedPaths } from '@/stores/codeIntelPulseSlice'
import { normalizeProtocolError } from '@/transport/client'
import type { Limits } from '@/layout'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { MarkdownBody } from '@/components/MarkdownBody'
import { QuickOpenModal } from '@/components/shell/QuickOpenModal'
import { BranchWorktreePopover } from './BranchWorktreePopover'
import { IdeCodeSurface, type Cm6SelectionSnippet, type Cm6SurfaceHandle } from './IdeCodeSurface'
import { WorkspaceProblemsPanel } from './WorkspaceProblemsPanel'
import { WorkspaceSearchPane } from './WorkspaceSearchPane'
import { IdeStatusBar } from './ide/IdeStatusBar'
import {
  IdeTreeContextMenu,
  type IdeTreeContextAction,
  type IdeTreeContextTarget,
} from './ide/IdeTreeContextMenu'
import { validateInlineEntryName, type InlineNameValidationError } from './ide/treeNamePolicy'
import { IdeDropConflictModal, IdeTrashConfirmModal } from './ide/IdeDropConflictModal'
import { RepoMapDrawer } from '@/components/ide/RepoMapDrawer'
import { LspSymbolHoverPopover } from '@/components/ide/LspSymbolHoverPopover'
import { Button } from '@/components/ui/button'
import { ExpandableIconButton } from '@/components/ui/expandable-icon-button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import { Badge } from '@/components/ui/badge'
import { ResizeHandle } from '@/components/ui/resize-handle'

const LazyIdeDiffSurface = lazy(() => import('./ide/IdeDiffSurface'))

const TREE_WIDTH_KEY = 'hexagon.ide.treeWidth'
const WORD_WRAP_KEY = 'hexagon.ide.wordWrap'

const IDE_TREE_DEFAULT_WIDTH = 220
const IDE_TREE_LIMITS: Limits = {
  min: 160,
  max: 420,
  snap: 110,
  collapsedWidth: 0,
}

function readStoredNumber(key: string, fallback: number, min: number, max: number): number {
  if (typeof localStorage === 'undefined') return fallback
  const raw = localStorage.getItem(key)
  if (!raw) return fallback
  const parsed = Number(raw)
  return Number.isFinite(parsed) ? Math.min(max, Math.max(min, Math.round(parsed))) : fallback
}

function readStoredBool(key: string, fallback: boolean): boolean {
  if (typeof localStorage === 'undefined') return fallback
  const raw = localStorage.getItem(key)
  if (raw === 'true') return true
  if (raw === 'false') return false
  return fallback
}

function clampCursorToContent(
  pos: { line: number; col: number } | undefined,
  content: string,
): { line: number; col: number } {
  if (!pos) return { line: 1, col: 1 }
  const lines = content.split('\n')
  const maxLine = Math.max(1, lines.length)
  const line = Math.max(1, Math.min(maxLine, Math.trunc(pos.line) || 1))
  const lineLen = lines[line - 1]?.length ?? 0
  const col = Math.max(1, Math.min(lineLen + 1, Math.trunc(pos.col) || 1))
  return { line, col }
}

interface InlineEditState {
  mode: 'create_file' | 'create_dir' | 'rename'
  parentDir: string
  targetRelPath?: string
  originalName?: string
  value: string
  error: InlineNameValidationError | null
}

export default function IdeEditorPane() {
  const { t } = useTranslation()
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const sessions = useAppStore((s) => s.sessions)
  const snapshots = useAppStore((s) => s.snapshots)
  const client = useAppStore((s) => s.client)
  const workspaceFilesByKey = useAppStore((s) => s.workspaceFilesByKey)
  const workspaceFilesErrorByKey = useAppStore((s) => s.workspaceFilesErrorByKey)
  const workspaceTreeVersionByScope = useAppStore((s) => s.workspaceTreeVersionByScope)
  const pickingWorkspace = useAppStore((s) => s.pickingWorkspace)
  const ideOpenTabs = useAppStore((s) => s.ideOpenTabs)
  const ideActivePath = useAppStore((s) => s.ideActivePath)
  const ideContentByPath = useAppStore((s) => s.ideContentByPath)
  const ideDraftsByPath = useAppStore((s) => s.ideDraftsByPath)
  const ideShaByPath = useAppStore((s) => s.ideShaByPath)
  const ideByteLengthByPath = useAppStore((s) => s.ideByteLengthByPath)
  const ideConflictByPath = useAppStore((s) => s.ideConflictByPath)
  const ideCandidateBackupByPath = useAppStore((s) => s.ideCandidateBackupByPath)
  const ideCheckoutWarningByPath = useAppStore((s) => s.ideCheckoutWarningByPath)
  const ideFileErrorByPath = useAppStore((s) => s.ideFileErrorByPath)
  const ideTruncatedByPath = useAppStore((s) => s.ideTruncatedByPath)
  const ideLoadingPath = useAppStore((s) => s.ideLoadingPath)
  const ideSavingPath = useAppStore((s) => s.ideSavingPath)
  const ideJumpTarget = useAppStore((s) => s.ideJumpTarget)
  const ideJumpColTarget = useAppStore((s) => s.ideJumpColTarget)
  const ideExpandedDirs = useAppStore((s) => s.ideExpandedDirs)
  const ideDiffMode = useAppStore((s) => s.ideDiffMode)
  const ideTreeCollapsed = useAppStore((s) => s.ideTreeCollapsed)
  const ideSidebarTab = useAppStore((s) => s.ideSidebarTab)
  const ideTreeFocusNonce = useAppStore((s) => s.ideTreeFocusNonce)
  const ideConsumedTreeFocusNonce = useAppStore((s) => s.ideConsumedTreeFocusNonce)
  const ideSearchFocusNonce = useAppStore((s) => s.ideSearchFocusNonce)
  const ideQuickOpenNonce = useAppStore((s) => s.ideQuickOpenNonce)
  const ideConsumedQuickOpenNonce = useAppStore((s) => s.ideConsumedQuickOpenNonce)
  const ideGitStatusByScope = useAppStore((s) => s.ideGitStatusByScope)
  const ideWorkingDiffByKey = useAppStore((s) => s.ideWorkingDiffByKey)
  const gitSearchByScope = useAppStore((s) => s.gitSearchByScope)
  const worktreesByScope = useAppStore((s) => s.worktreesByScope)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const turnDiffBySession = useAppStore((s) => s.turnDiffBySession)
  const revertingHunkKey = useAppStore((s) =>
    s.activeSessionId ? (s.revertingHunkBySession[s.activeSessionId] ?? null) : null,
  )
  const loadTurnDiff = useAppStore((s) => s.loadTurnDiff)
  const revertTurnHunk = useAppStore((s) => s.revertTurnHunk)
  const liveTurns = useAppStore((s) => s.liveTurns)
  const liveTurnsBySession = useAppStore((s) => s.liveTurnsBySession)
  const activeRuns = useAppStore((s) => s.activeRuns)
  const activeRunsSnapshotAtMs = useAppStore((s) => s.activeRunsSnapshotAtMs)
  const needsYouEntries = useAppStore((s) => s.needsYouEntries)
  const sidecarOpen = useAppStore((s) => s.sidecarOpen)
  const activeWorkbenchTabKind = useAppStore(
    (s) => (s.workbenchTabs.find((tb) => tb.id === s.activeWorkbenchTabId) ?? s.workbenchTabs[0] ?? null)?.kind ?? null,
  )
  const activeView = useAppStore((s) => s.activeView)
  const composerFocusSeq = useAppStore((s) => s.composerFocusSeq)
  const openWorkbenchTab = useAppStore((s) => s.openWorkbenchTab)
  const refreshWorkspaceDiagnostics = useAppStore((s) => s.refreshWorkspaceDiagnostics)
  const subscribeWorkspaceDiagnostics = useAppStore((s) => s.subscribeWorkspaceDiagnostics)
  const unsubscribeWorkspaceDiagnostics = useAppStore((s) => s.unsubscribeWorkspaceDiagnostics)

  const loadWorkspaceFiles = useAppStore((s) => s.loadWorkspaceFiles)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile)
  const openFileAtLocation = useAppStore((s) => s.openFileAtLocation)
  const updateIdeDraft = useAppStore((s) => s.updateIdeDraft)
  const saveWorkspaceFile = useAppStore((s) => s.saveWorkspaceFile)
  const reloadWorkspaceFilePreservingCandidate = useAppStore((s) => s.reloadWorkspaceFilePreservingCandidate)
  const restoreIdeCandidate = useAppStore((s) => s.restoreIdeCandidate)
  const dismissIdeCandidateBackup = useAppStore((s) => s.dismissIdeCandidateBackup)
  const forceReapplyIdeCandidate = useAppStore((s) => s.forceReapplyIdeCandidate)
  const revealWorkspaceFile = useAppStore((s) => s.revealWorkspaceFile)
  const openWorkspaceFileWith = useAppStore((s) => s.openWorkspaceFileWith)
  const openWorkspaceInEditor = useAppStore((s) => s.openWorkspaceInEditor)
  const openWorkspaceInTerminal = useAppStore((s) => s.openWorkspaceInTerminal)
  const closeIdeTab = useAppStore((s) => s.closeIdeTab)
  const setIdeActivePath = useAppStore((s) => s.setIdeActivePath)
  const setIdeExpandedDirs = useAppStore((s) => s.setIdeExpandedDirs)
  const expandIdeDirForScope = useAppStore((s) => s.expandIdeDirForScope)
  const toggleIdeExpandedDir = useAppStore((s) => s.toggleIdeExpandedDir)
  const collapseAllIdeDirs = useAppStore((s) => s.collapseAllIdeDirs)
  const setIdeDiffMode = useAppStore((s) => s.setIdeDiffMode)
  const setIdeTreeCollapsed = useAppStore((s) => s.setIdeTreeCollapsed)
  const setIdeSidebarTab = useAppStore((s) => s.setIdeSidebarTab)
  const markIdeTreeFocusConsumed = useAppStore((s) => s.markIdeTreeFocusConsumed)
  const requestIdeWorkspaceSearch = useAppStore((s) => s.requestIdeWorkspaceSearch)
  const requestIdeQuickOpen = useAppStore((s) => s.requestIdeQuickOpen)
  const loadIdeGitStatus = useAppStore((s) => s.loadIdeGitStatus)
  const reconcileIdeTabsForCheckout = useAppStore((s) => s.reconcileIdeTabsForCheckout)
  const refreshGitWorkingStatus = useAppStore((s) => s.refreshGitWorkingStatus)
  const loadIdeWorkingDiff = useAppStore((s) => s.loadIdeWorkingDiff)
  const createWorkspaceEntry = useAppStore((s) => s.createWorkspaceEntry)
  const renameWorkspaceEntry = useAppStore((s) => s.renameWorkspaceEntry)
  const inspectWorkspaceEntryForTrash = useAppStore((s) => s.inspectWorkspaceEntryForTrash)
  const trashWorkspaceEntry = useAppStore((s) => s.trashWorkspaceEntry)
  const commitDroppedImport = useAppStore((s) => s.commitDroppedImport)
  const insertComposerText = useAppStore((s) => s.insertComposerText)
  const requestComposerFocus = useAppStore((s) => s.requestComposerFocus)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const pushToast = useAppStore((s) => s.pushToast)

  const [treeWidth, setTreeWidth] = useState<number>(() =>
    readStoredNumber(TREE_WIDTH_KEY, IDE_TREE_DEFAULT_WIDTH, IDE_TREE_LIMITS.min, IDE_TREE_LIMITS.max),
  )
  const [wordWrap, setWordWrap] = useState<boolean>(() => readStoredBool(WORD_WRAP_KEY, false))
  const [filterText, setFilterText] = useState('')
  const [refreshingTree, setRefreshingTree] = useState(false)
  const [selectedSnippet, setSelectedSnippet] = useState<(Cm6SelectionSnippet & { path: string }) | null>(null)
  const [markdownModeByPath, setMarkdownModeByPath] = useState<Record<string, 'preview' | 'source'>>({})
  const [reauthorizing, setReauthorizing] = useState(false)
  const [cursorPosByPath, setCursorPosByPath] = useState<Record<string, { line: number; col: number }>>({})
  const [largeFileGuardActive, setLargeFileGuardActive] = useState(false)
  const [loadedDiffKey, setLoadedDiffKey] = useState<string>('')
  const [diffErrorByKey, setDiffErrorByKey] = useState<Record<string, string | null>>({})
  const [diffRetryNonce, setDiffRetryNonce] = useState(0)
  const [problemsOpen, setProblemsOpen] = useState(false)
  const [lspPopoverOpen, setLspPopoverOpen] = useState(false)
  const [lspTriggerPos, setLspTriggerPos] = useState<{ line: number; character: number } | null>(null)
  const repoMapDrawerOpen = useAppStore((s) => s.repoMapDrawerOpen)
  const setRepoMapDrawerOpen = useAppStore((s) => s.setRepoMapDrawerOpen)
  const queryLspGotoDefinition = useAppStore((s) => s.queryLspGotoDefinition)
  const refreshLspHostStatus = useAppStore((s) => s.refreshLspHostStatus)
  const [manualQuickOpen, setManualQuickOpen] = useState(false)
  const quickOpenVisible = manualQuickOpen || ideQuickOpenNonce > ideConsumedQuickOpenNonce
  const setQuickOpenVisible = useCallback(
    (next: boolean) => {
      setManualQuickOpen(next)
      if (!next) {
        const cur = useAppStore.getState()
        if (cur.ideQuickOpenNonce > cur.ideConsumedQuickOpenNonce) {
          cur.markIdeQuickOpenConsumed(cur.ideQuickOpenNonce)
        }
      }
    },
    [],
  )
  const [pendingFocusTarget, setPendingFocusTarget] = useState<{ path: string; nonce: number } | null>(null)
  const [viewReadyTick, setViewReadyTick] = useState(0)
  const [ideBodyWidth, setIdeBodyWidth] = useState<number>(0)
  const quickOpenSelectedRef = useRef(false)
  const ideBodyRef = useRef<HTMLDivElement | null>(null)

  useEffect(
    () => () => {
      const cur = useAppStore.getState()
      if (cur.ideQuickOpenNonce > cur.ideConsumedQuickOpenNonce) {
        cur.markIdeQuickOpenConsumed(cur.ideQuickOpenNonce)
      }
    },
    [],
  )

  useEffect(() => {
    const node = ideBodyRef.current
    if (!node) return
    const measure = () => {
      const w = Math.round(node.getBoundingClientRect().width || node.clientWidth || 0)
      if (w > 0) setIdeBodyWidth(w)
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver(measure)
    ro.observe(node)
    return () => ro.disconnect()
  }, [])

  // Context menu, inline create/rename, trash confirm, and Finder drag-in states
  const [contextMenu, setContextMenu] = useState<{
    open: boolean
    x: number
    y: number
    target: IdeTreeContextTarget | null
    returnFocusEl: HTMLElement | null
  }>({ open: false, x: 0, y: 0, target: null, returnFocusEl: null })
  const [inlineEdit, setInlineEdit] = useState<InlineEditState | null>(null)
  const [trashConfirm, setTrashConfirm] = useState<{ info: TrashInspectResult; trashing: boolean } | null>(null)
  const [stagedDrop, setStagedDrop] = useState<StageDroppedImportResult | null>(null)
  const [committingDrop, setCommittingDrop] = useState(false)
  const [dragHoverState, setDragHoverState] = useState<{ active: boolean; targetDir: string; isBlankArea: boolean }>({
    active: false,
    targetDir: '',
    isBlankArea: false,
  })

  const mountedRef = useRef(true)
  const expandedDirsRef = useRef<Record<string, boolean>>({})
  const seenTreeVersionRef = useRef<{ key: string; version: number }>({ key: '', version: 0 })
  const fallbackRefreshTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const hoverExpandTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const hoverTargetDirRef = useRef<string>('')
  const previewTabRef = useRef<HTMLButtonElement | null>(null)
  const sourceTabRef = useRef<HTMLButtonElement | null>(null)
  const filterInputRef = useRef<HTMLInputElement | null>(null)
  const inlineInputRef = useRef<HTMLInputElement | null>(null)
  const treeContainerRef = useRef<HTMLElement | null>(null)
  const markdownPreviewRef = useRef<HTMLDivElement | null>(null)
  const nonEditablePlaceholderRef = useRef<HTMLDivElement | null>(null)
  const surfaceRef = useRef<Cm6SurfaceHandle | null>(null)
  const nextFocusNonceRef = useRef(0)
  const consumedFocusNonceRef = useRef<number | null>(null)
  const lastHandledJumpNonceRef = useRef<number | null>(null)

  const handleViewReady = useCallback(() => {
    setViewReadyTick((n) => n + 1)
  }, [])

  const handleQuickOpenFileOpened = useCallback((path: string) => {
    quickOpenSelectedRef.current = true
    nextFocusNonceRef.current += 1
    setPendingFocusTarget({ path, nonce: nextFocusNonceRef.current })
  }, [])

  useEffect(() => {
    expandedDirsRef.current = ideExpandedDirs
  }, [ideExpandedDirs])

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      if (hoverExpandTimerRef.current) {
        clearTimeout(hoverExpandTimerRef.current)
        hoverExpandTimerRef.current = null
      }
    }
  }, [])

  const persistTreeWidth = useCallback((w: number) => {
    const clamped = Math.min(IDE_TREE_LIMITS.max, Math.max(IDE_TREE_LIMITS.min, Math.round(w)))
    setTreeWidth(clamped)
    if (typeof localStorage !== 'undefined') localStorage.setItem(TREE_WIDTH_KEY, String(clamped))
  }, [])

  // Hydrate explicit localStorage preference on mount when no programmatic tree-focus nonce is pending.
  useEffect(() => {
    const stored = readExplicitStoredIdeTreeCollapsed()
    const cur = useAppStore.getState()
    if (stored !== null && stored !== cur.ideTreeCollapsed && cur.ideTreeFocusNonce === cur.ideConsumedTreeFocusNonce) {
      cur.setIdeTreeCollapsed(stored)
    }
  }, [])

  // INV-D84-06: Deterministic file-tree focus transfer after ⇧⌘E opens/switches/expands Files (zero timer guesses).
  useEffect(() => {
    if (
      ideTreeFocusNonce <= ideConsumedTreeFocusNonce ||
      ideTreeCollapsed ||
      ideSidebarTab !== 'files'
    ) {
      return
    }
    const target = treeContainerRef.current
    if (!target) return
    setPendingFocusTarget(null)
    target.focus({ preventScroll: true })
    if (document.activeElement === target || target.contains(document.activeElement)) {
      markIdeTreeFocusConsumed(ideTreeFocusNonce)
    }
  }, [
    ideTreeFocusNonce,
    ideConsumedTreeFocusNonce,
    ideTreeCollapsed,
    ideSidebarTab,
    markIdeTreeFocusConsumed,
  ])

  const toggleWordWrap = useCallback(() => {
    setWordWrap((prev) => {
      const next = !prev
      if (typeof localStorage !== 'undefined') localStorage.setItem(WORD_WRAP_KEY, String(next))
      return next
    })
  }, [])

  const workspace = activeSessionId
    ? (snapshots[activeSessionId]?.summary.workspace ??
        sessions.find((s) => s.session_id === activeSessionId)?.workspace ??
        ({ kind: 'unbound' as const }))
    : ({ kind: 'unbound' as const })
  const scopeId = workspace.kind !== 'unbound' ? workspace.scope_id : null
  const activeWorktreeId = scopeId ? (worktreesByScope[scopeId]?.[0]?.worktree_id ?? '') : ''
  const checkoutSig = scopeId
    ? computeWorkspaceCheckoutSig(scopeId, {
        worktreesByScope,
        ideGitStatusByScope,
        boundWorkspaces,
        workspace,
      })
    : null
  const scopedPathKey = useCallback(
    (relPath: string) => `${scopeId ?? 'virtual'}:${activeWorktreeId}:${relPath}`,
    [scopeId, activeWorktreeId],
  )
  const workspaceRootDisplay = workspace.kind !== 'unbound' ? workspace.display_name : ''
  const isGitWorkspace = workspace.kind === 'git_repo' || Boolean(ideGitStatusByScope[scopeId ?? '']?.branch)
  const treeScopeKey = activeSessionId && scopeId ? `${activeSessionId}:${scopeId}` : ''
  const workspaceTreeVersion = scopeId ? (workspaceTreeVersionByScope[scopeId] ?? 0) : 0

  const hasLoadedGitStatus = Boolean(scopeId && scopeId in ideGitStatusByScope)
  useEffect(() => {
    if (!scopeId || !checkoutSig) return
    if (isGitWorkspace && !hasLoadedGitStatus) return
    const recorded = useAppStore.getState().ideCheckoutSigByScope[scopeId] ?? null
    if (recorded === checkoutSig) return
    void reconcileIdeTabsForCheckout(scopeId, checkoutSig, { sessionId: activeSessionId })
  }, [scopeId, checkoutSig, isGitWorkspace, hasLoadedGitStatus, activeSessionId, reconcileIdeTabsForCheckout])

  useEffect(() => {
    if (!activeSessionId || !scopeId) {
      seenTreeVersionRef.current = { key: '', version: 0 }
      return
    }
    const curVersion = useAppStore.getState().workspaceTreeVersionByScope[scopeId] ?? 0
    seenTreeVersionRef.current = { key: `${activeSessionId}:${scopeId}`, version: curVersion }
    void loadWorkspaceFiles(activeSessionId, scopeId, null)
    void loadIdeGitStatus(scopeId)
    if (workspace.kind === 'git_repo') {
      void refreshGitWorkingStatus(scopeId)
    }
  }, [activeSessionId, scopeId, workspace.kind, loadWorkspaceFiles, loadIdeGitStatus, refreshGitWorkingStatus])

  const rootKey = scopeId ? `${scopeId}:` : ''
  const rootEntries = useMemo(() => workspaceFilesByKey[rootKey] ?? [], [workspaceFilesByKey, rootKey])
  const rootError = rootKey ? (workspaceFilesErrorByKey[rootKey] ?? null) : null
  const isWorkspaceUnauthorized = rootError?.code === 'unauthorized'

  useEffect(() => {
    if (!activeSessionId || !scopeId || workspaceTreeVersion <= 0 || seenTreeVersionRef.current.key !== treeScopeKey) return
    if (isWorkspaceUnauthorized) {
      seenTreeVersionRef.current = { key: treeScopeKey, version: workspaceTreeVersion }
      return
    }
    if (workspaceTreeVersion === seenTreeVersionRef.current.version) return
    if (fallbackRefreshTimerRef.current) {
      clearTimeout(fallbackRefreshTimerRef.current)
      fallbackRefreshTimerRef.current = null
    }
    const refreshTree = () => {
      if (!mountedRef.current) return
      void loadWorkspaceFiles(activeSessionId, scopeId, null, { silent: true })
      const dirs = Object.entries(expandedDirsRef.current).filter(([, open]) => open).map(([dir]) => dir).slice(0, 8)
      for (const dir of dirs) void loadWorkspaceFiles(activeSessionId, scopeId, dir, { silent: true })
    }
    const timer = setTimeout(() => {
      seenTreeVersionRef.current = { key: treeScopeKey, version: workspaceTreeVersion }
      refreshTree()
      fallbackRefreshTimerRef.current = setTimeout(() => {
        fallbackRefreshTimerRef.current = null
        refreshTree()
      }, 600)
    }, 150)
    return () => {
      clearTimeout(timer)
      if (fallbackRefreshTimerRef.current) {
        clearTimeout(fallbackRefreshTimerRef.current)
        fallbackRefreshTimerRef.current = null
      }
    }
  }, [activeSessionId, scopeId, treeScopeKey, workspaceTreeVersion, isWorkspaceUnauthorized, loadWorkspaceFiles])

  const filteredRootEntries = useMemo(() => {
    const q = filterText.trim().toLowerCase()
    if (!q) return rootEntries
    return rootEntries.filter((e) => e.name.toLowerCase().includes(q) || e.rel_path.toLowerCase().includes(q))
  }, [rootEntries, filterText])

  const visibleOpenTabs = useMemo(
    () => (scopeId ? ideOpenTabs : ideOpenTabs.filter((p) => p.startsWith('attached/'))),
    [scopeId, ideOpenTabs],
  )
  const isVirtual = Boolean(ideActivePath?.startsWith('attached/'))
  const effectiveActivePath = ideActivePath && (scopeId || isVirtual) ? ideActivePath : null

  const activeContent = effectiveActivePath
    ? (ideDraftsByPath[effectiveActivePath] ?? ideContentByPath[effectiveActivePath] ?? '')
    : ''
  const isDirty = Boolean(
    effectiveActivePath &&
      ideDraftsByPath[effectiveActivePath] !== undefined &&
      ideDraftsByPath[effectiveActivePath] !== ideContentByPath[effectiveActivePath],
  )
  const conflictMsg = effectiveActivePath ? ideConflictByPath[effectiveActivePath] : null
  const checkoutWarning = effectiveActivePath ? (ideCheckoutWarningByPath[effectiveActivePath] ?? null) : null
  const candidateBackup = effectiveActivePath ? (ideCandidateBackupByPath[effectiveActivePath] ?? null) : null
  const fileErrorMsg = effectiveActivePath ? (ideFileErrorByPath[effectiveActivePath] ?? null) : null
  const isTruncated = Boolean(effectiveActivePath && ideTruncatedByPath[effectiveActivePath])
  const expectedSha = effectiveActivePath ? (ideShaByPath[effectiveActivePath] ?? null) : null
  const activeByteLength = effectiveActivePath ? ideByteLengthByPath[effectiveActivePath] : undefined
  const highlightedLine = ideJumpTarget && ideJumpTarget.path === effectiveActivePath ? ideJumpTarget.line : null
  const canSave = Boolean(
    activeSessionId && scopeId && effectiveActivePath && !isVirtual && isDirty && !isTruncated && expectedSha !== null,
  )
  const isMarkdownFile = Boolean(effectiveActivePath && isMarkdownPath(effectiveActivePath))
  const activeMarkdownMode: 'preview' | 'source' =
    effectiveActivePath && isMarkdownFile
      ? (markdownModeByPath[scopedPathKey(effectiveActivePath)] ?? 'preview')
      : 'source'
  const isMarkdownPreview = isMarkdownFile && activeMarkdownMode === 'preview' && !ideDiffMode
  const isTargetLoading = Boolean(effectiveActivePath && ideLoadingPath === effectiveActivePath)
  const isNonEditablePlaceholder = Boolean(
    effectiveActivePath &&
      !isTargetLoading &&
      (Boolean(fileErrorMsg) || isVirtual || isTruncated || expectedSha === null),
  )

  const isIdeWorkbenchActive = sidecarOpen && activeWorkbenchTabKind === 'ide' && activeView === 'chat'
  const [trackedFocusContext, setTrackedFocusContext] = useState({
    scopeId,
    effectiveActivePath,
    isIdeWorkbenchActive,
    composerFocusSeq,
  })
  if (
    trackedFocusContext.scopeId !== scopeId ||
    trackedFocusContext.effectiveActivePath !== effectiveActivePath ||
    trackedFocusContext.isIdeWorkbenchActive !== isIdeWorkbenchActive ||
    trackedFocusContext.composerFocusSeq !== composerFocusSeq
  ) {
    const scopeChanged = trackedFocusContext.scopeId !== scopeId
    const pathChangedAway =
      trackedFocusContext.effectiveActivePath !== effectiveActivePath &&
      pendingFocusTarget !== null &&
      pendingFocusTarget.path !== effectiveActivePath
    const hidOrLeftIde = !isIdeWorkbenchActive && trackedFocusContext.isIdeWorkbenchActive !== isIdeWorkbenchActive
    const composerRequested = trackedFocusContext.composerFocusSeq !== composerFocusSeq
    setTrackedFocusContext({ scopeId, effectiveActivePath, isIdeWorkbenchActive, composerFocusSeq })
    if (pendingFocusTarget && (scopeChanged || pathChangedAway || hidOrLeftIde || composerRequested)) {
      setPendingFocusTarget(null)
    }
  }

  // INV-D83-05 (B2): Cancel pending lazy focus if user explicitly moves focus to an external control
  // (e.g. chat composer or left sidebar) while LazyCm6CodeSurface is still mounting.
  useEffect(() => {
    if (!pendingFocusTarget || quickOpenVisible) return
    const onFocusInCapture = (e: FocusEvent) => {
      const target = e.target
      if (!(target instanceof Element)) return
      if (target === document.body || target === document.documentElement) return
      if (target.closest('[data-hex-ide-workbench="true"]')) return
      if (target.closest('[data-slot="quick-open-modal"], [data-slot="dialog-content"], [data-slot="dialog-overlay"]')) {
        return
      }
      setPendingFocusTarget(null)
    }
    document.addEventListener('focusin', onFocusInCapture, true)
    return () => document.removeEventListener('focusin', onFocusInCapture, true)
  }, [pendingFocusTarget, quickOpenVisible])

  // INV-D83-05: Deterministic post-QuickOpen focus transfer (zero timer guesses).
  // Stays armed while QuickOpen is visible, file is loading, or lazy Cm6CodeSurface is mounting;
  // clears only once document.activeElement actually lands inside the expected target surface.
  useEffect(() => {
    if (
      !pendingFocusTarget ||
      consumedFocusNonceRef.current === pendingFocusTarget.nonce ||
      quickOpenVisible ||
      ideDiffMode ||
      effectiveActivePath !== pendingFocusTarget.path ||
      isTargetLoading
    ) {
      return
    }

    let expectedContainer: HTMLElement | null = null
    if (isMarkdownPreview) {
      if (markdownPreviewRef.current) {
        markdownPreviewRef.current.focus({ preventScroll: true })
        expectedContainer = markdownPreviewRef.current
      }
    } else if (isNonEditablePlaceholder) {
      if (nonEditablePlaceholderRef.current) {
        nonEditablePlaceholderRef.current.focus({ preventScroll: true })
        expectedContainer = nonEditablePlaceholderRef.current
      }
    } else {
      const view = surfaceRef.current?.getView()
      if (view) {
        surfaceRef.current?.focus()
        expectedContainer = view.dom
      }
    }

    if (!expectedContainer) return

    const activeEl = typeof document !== 'undefined' ? document.activeElement : null
    const landedInExpectedSurface = Boolean(
      activeEl &&
        typeof activeEl.closest === 'function' &&
        activeEl.closest('[data-hex-ide-workbench="true"]') &&
        (activeEl === expectedContainer || expectedContainer.contains(activeEl)),
    )
    if (landedInExpectedSurface) {
      const targetNonce = pendingFocusTarget.nonce
      consumedFocusNonceRef.current = targetNonce
      queueMicrotask(() => {
        if (!mountedRef.current) return
        setPendingFocusTarget((cur) => (cur && cur.nonce === targetNonce ? null : cur))
      })
    }
  }, [
    pendingFocusTarget,
    quickOpenVisible,
    effectiveActivePath,
    isMarkdownPreview,
    ideDiffMode,
    isTargetLoading,
    isNonEditablePlaceholder,
    viewReadyTick,
  ])
  const activeLangInfo = useMemo(
    () => (effectiveActivePath ? inferIdeLanguageInfo(effectiveActivePath) : null),
    [effectiveActivePath],
  )

  const gitStatus = scopeId ? (ideGitStatusByScope[scopeId] ?? null) : null
  const gitSearchBucket = selectGitSearchBucket(gitSearchByScope, scopeId)
  const diagnosticsSnapshot = gitSearchBucket.diagnostics
  const activeFileDiagnostics = useMemo(() => {
    if (!effectiveActivePath || isVirtual || !diagnosticsSnapshot?.diagnostics?.length) return []
    return diagnosticsSnapshot.diagnostics.filter((d) => d.rel_path === effectiveActivePath)
  }, [effectiveActivePath, isVirtual, diagnosticsSnapshot])
  const diagErrorCount =
    diagnosticsSnapshot?.error_count ??
    (diagnosticsSnapshot?.diagnostics?.filter((d) => (d.severity ?? 'error') === 'error').length ?? 0)
  const diagWarningCount =
    diagnosticsSnapshot?.warning_count ??
    (diagnosticsSnapshot?.diagnostics?.filter((d) => d.severity === 'warning').length ?? 0)
  // B5 + R3-N1 + D8.2 + V49 §5B: Distinguish active AI streaming output vs approval-wait-only pause,
  // and detect sibling active sessions/specialists while current session is waiting approval.
  const {
    isActiveTurnRunning,
    isAiStreamingOutput,
    currentSessionWaitingApproval,
    siblingBusySessionNames,
  } = useMemo(
    () =>
      deriveWorkspaceTurnActivityState({
        scopeId,
        activeSessionId,
        sessions,
        snapshots,
        liveTurns,
        liveTurnsBySession,
        activeRuns,
        activeRunsSynced: activeRunsSnapshotAtMs !== null,
        needsYouEntries,
        worktreesByScope,
      }),
    [
      scopeId,
      activeSessionId,
      sessions,
      snapshots,
      liveTurns,
      liveTurnsBySession,
      activeRuns,
      activeRunsSnapshotAtMs,
      needsYouEntries,
      worktreesByScope,
    ],
  )
  const hasUnsavedIdeDrafts = useMemo(
    () =>
      visibleOpenTabs.some(
        (p) => !p.startsWith('attached/') && ideDraftsByPath[p] !== undefined && ideDraftsByPath[p] !== ideContentByPath[p],
      ),
    [visibleOpenTabs, ideDraftsByPath, ideContentByPath],
  )
  // B2: Unified monotonic nonce match between ideJumpTarget and ideJumpColTarget (zero Date.now() collision).
  const mergedJumpTarget = useMemo(() => {
    if (!ideJumpTarget) return null
    if (
      ideJumpColTarget &&
      ideJumpColTarget.path === ideJumpTarget.path &&
      ideJumpColTarget.line === ideJumpTarget.line &&
      ideJumpColTarget.nonce === ideJumpTarget.nonce
    ) {
      return {
        path: ideJumpTarget.path,
        line: ideJumpTarget.line,
        col: ideJumpColTarget.col,
        nonce: ideJumpTarget.nonce,
      }
    }
    return ideJumpTarget
  }, [ideJumpTarget, ideJumpColTarget])

  // B8: Include `client` in deps so client reconnect/replacement re-subscribes even when `scopeId` is unchanged.
  useEffect(() => {
    if (!scopeId) {
      void unsubscribeWorkspaceDiagnostics()
      return
    }
    void refreshWorkspaceDiagnostics(scopeId)
    void subscribeWorkspaceDiagnostics(scopeId)
    return () => {
      void unsubscribeWorkspaceDiagnostics()
    }
  }, [client, scopeId, refreshWorkspaceDiagnostics, subscribeWorkspaceDiagnostics, unsubscribeWorkspaceDiagnostics])
  const activeFileHasUncommittedChanges = useMemo(() => {
    if (!effectiveActivePath || isVirtual) return false
    if (isDirty) return true
    if (gitStatus?.entries?.some((e) => e.rel_path === effectiveActivePath)) return true
    return Object.values(workspaceFilesByKey).some((list) =>
      list.some((e) => e.rel_path === effectiveActivePath && Boolean(e.git_status)),
    )
  }, [effectiveActivePath, isVirtual, isDirty, gitStatus, workspaceFilesByKey])

  const gitDiffKey = scopeId && effectiveActivePath ? `${scopeId}:${effectiveActivePath}:wt` : ''
  const activeGitDiffEntry = gitDiffKey ? (ideWorkingDiffByKey[gitDiffKey] ?? null) : null
  const activeTurnDiff = activeSessionId ? (turnDiffBySession[activeSessionId] ?? null) : null
  const activeCheckpointDiffEntry = useMemo(() => {
    if (!effectiveActivePath || !activeTurnDiff) return null
    return activeTurnDiff.files.find((f) => f.relative_path === effectiveActivePath) ?? null
  }, [effectiveActivePath, activeTurnDiff])

  // V413 §12A (INV-V413-SEC12A-02): Automatically hydrate Turn Shadow Checkpoint diff when opening IDE Diff.
  useEffect(() => {
    if (!ideDiffMode || !activeSessionId || isVirtual) return
    void loadTurnDiff(activeSessionId, null, { silent: true })
  }, [ideDiffMode, activeSessionId, isVirtual, diffRetryNonce, loadTurnDiff])

  const diffLoading = Boolean(ideDiffMode && gitDiffKey && !isVirtual && loadedDiffKey !== gitDiffKey)
  const activeDiffError = gitDiffKey ? (diffErrorByKey[gitDiffKey] ?? null) : null

  useEffect(() => {
    if (!ideDiffMode || !scopeId || !effectiveActivePath || isVirtual || !gitDiffKey) return
    let cancelled = false
    void loadIdeWorkingDiff(scopeId, effectiveActivePath, false)
      .then(async (entry) => {
        if (cancelled) return
        if (entry !== null) {
          setDiffErrorByKey((prev) => (prev[gitDiffKey] ? { ...prev, [gitDiffKey]: null } : prev))
          return
        }
        if (activeFileHasUncommittedChanges && !isDirty) {
          try {
            await client.query({
              op: 'get_git_working_diff',
              workspace_scope_id: scopeId,
              rel_path: effectiveActivePath,
              staged: false,
            })
            if (!cancelled) {
              setDiffErrorByKey((prev) => (prev[gitDiffKey] ? { ...prev, [gitDiffKey]: null } : prev))
            }
          } catch (err) {
            if (!cancelled) {
              setDiffErrorByKey((prev) => ({
                ...prev,
                [gitDiffKey]: formatProtocolErrorMessage(normalizeProtocolError(err)),
              }))
            }
          }
        }
      })
      .finally(() => {
        if (!cancelled) setLoadedDiffKey(gitDiffKey)
      })
    return () => {
      cancelled = true
    }
  }, [
    ideDiffMode,
    scopeId,
    effectiveActivePath,
    isVirtual,
    gitDiffKey,
    diffRetryNonce,
    activeFileHasUncommittedChanges,
    isDirty,
    client,
    loadIdeWorkingDiff,
  ])

  const effectiveCursorPos = useMemo(
    () =>
      clampCursorToContent(
        effectiveActivePath ? cursorPosByPath[scopedPathKey(effectiveActivePath)] : undefined,
        activeContent,
      ),
    [effectiveActivePath, cursorPosByPath, scopedPathKey, activeContent],
  )
  // V43-TRACK-C (INV-V43-10): Stable memoized LspPosition eliminates infinite lsp_hover refetch loop.
  const lspPosition = useMemo(
    () =>
      lspTriggerPos ?? {
        line: Math.max(0, effectiveCursorPos.line - 1),
        character: Math.max(0, effectiveCursorPos.col - 1),
      },
    [lspTriggerPos, effectiveCursorPos.line, effectiveCursorPos.col],
  )
  const isEditableCodeSurface = Boolean(effectiveActivePath && !ideDiffMode && !isMarkdownPreview)

  const lspResetKey = `${effectiveActivePath ?? ''}|${ideDiffMode ? '1' : '0'}|${isMarkdownPreview ? '1' : '0'}`
  const [prevLspResetKey, setPrevLspResetKey] = useState(lspResetKey)
  if (prevLspResetKey !== lspResetKey) {
    setPrevLspResetKey(lspResetKey)
    if (lspTriggerPos !== null) setLspTriggerPos(null)
  }
  const repoMapMentionedPaths = useMemo(() => filterRepoMapMentionedPaths(ideOpenTabs), [ideOpenTabs])

  // INV-V38-DROP-01 & INV-V38-DROP-02: Native drag hover (zero-path) & Stage 1 drop subscriptions.
  const clearDragHover = useCallback(() => {
    if (hoverExpandTimerRef.current) {
      clearTimeout(hoverExpandTimerRef.current)
      hoverExpandTimerRef.current = null
    }
    hoverTargetDirRef.current = ''
    setDragHoverState((prev) => (prev.active ? { active: false, targetDir: '', isBlankArea: false } : prev))
  }, [])

  useEffect(() => {
    if (!client.subscribeNativeDragHover) return
    let active = true
    let unlisten: (() => void) | null = null
    void client
      .subscribeNativeDragHover((ev) => {
        if (!active) return
        if (ev.phase === 'leave') {
          clearDragHover()
          return
        }
        const hit =
          typeof document !== 'undefined' && typeof document.elementFromPoint === 'function'
            ? document.elementFromPoint(ev.x, ev.y)?.closest<HTMLElement>('[data-hex-drop="ide_tree"]')
            : null
        if (!hit) {
          clearDragHover()
          return
        }
        const targetDir = hit.dataset.hexTargetRelDir ?? ''
        const isBlankArea = hit.dataset.hexDropBlank === 'true'
        setDragHoverState({ active: true, targetDir, isBlankArea })

        if (targetDir !== hoverTargetDirRef.current) {
          if (hoverExpandTimerRef.current) {
            clearTimeout(hoverExpandTimerRef.current)
            hoverExpandTimerRef.current = null
          }
          hoverTargetDirRef.current = targetDir
          if (targetDir && !isBlankArea && !expandedDirsRef.current[targetDir]) {
            hoverExpandTimerRef.current = setTimeout(() => {
              hoverExpandTimerRef.current = null
              if (!mountedRef.current || hoverTargetDirRef.current !== targetDir) return
              setIdeExpandedDirs((prev) => (prev[targetDir] ? prev : { ...prev, [targetDir]: true }))
              if (activeSessionId && scopeId) {
                void loadWorkspaceFiles(activeSessionId, scopeId, targetDir, { silent: true })
              }
            }, 500)
          }
        }
      })
      .then((fn) => {
        if (!active) fn()
        else unlisten = fn
      })

    const onWindowBlur = () => clearDragHover()
    window.addEventListener('blur', onWindowBlur)
    return () => {
      active = false
      window.removeEventListener('blur', onWindowBlur)
      clearDragHover()
      unlisten?.()
    }
  }, [client, clearDragHover, setIdeExpandedDirs, activeSessionId, scopeId, loadWorkspaceFiles])

  useEffect(() => {
    if (!client.subscribeIdeDropStaged) return
    let active = true
    let unlisten: (() => void) | null = null
    void client
      .subscribeIdeDropStaged((staged) => {
        if (!active) return
        clearDragHover()
        if (staged.auto_committed) {
          const prefixes = staged.target_rel_dir
            ? expandIdeDirForScope(staged.scope_id, staged.target_rel_dir)
            : []
          for (const dir of prefixes) {
            void loadWorkspaceFiles(staged.session_id, staged.scope_id, dir, { silent: true })
          }
          void loadWorkspaceFiles(staged.session_id, staged.scope_id, null, { silent: true })
          const skipped = (staged.skipped_protected_count ?? 0) + (staged.skipped_symlink_count ?? 0)
          if (skipped > 0) {
            pushToast({
              tone: 'info',
              text: t('ide.dropSkippedSummaryToast', {
                imported: staged.imported_count ?? 0,
                skipped,
              }),
            })
          } else if ((staged.imported_count ?? 0) > 0) {
            pushToast({
              tone: 'ok',
              text: t('ide.dropImportedToast', { count: staged.imported_count ?? 0 }),
            })
          }
          return
        }
        if ((staged.conflicts ?? []).length > 0) {
          setStagedDrop(staged)
        }
      })
      .then((fn) => {
        if (!active) fn()
        else unlisten = fn
      })
    return () => {
      active = false
      unlisten?.()
    }
  }, [client, clearDragHover, expandIdeDirForScope, loadWorkspaceFiles, pushToast, t])

  // INV-V38-KEY-01: Focus-scoped IDE shortcuts (capture phase intercepts ⇧⌘F before App.tsx global listener).
  const hasInlineEdit = Boolean(inlineEdit)
  useEffect(() => {
    const onWindowKeyDownCapture = (e: KeyboardEvent) => {
      if (isComposingEvent(e)) return
      const store = useAppStore.getState()
      const hasGlobalModal =
        store.commandPaletteOpen ||
        store.searchModalOpen ||
        store.settingsOpen ||
        Boolean(stagedDrop) ||
        Boolean(trashConfirm) ||
        Boolean(document.querySelector('[data-slot="dialog-content"], [data-slot="alert-dialog-content"]'))

      const activeKind =
        (store.workbenchTabs.find((tb) => tb.id === store.activeWorkbenchTabId) ?? store.workbenchTabs[0] ?? null)
          ?.kind ?? null

      if (matches(e, bindingFor('searchHistory'), isMac)) {
        if (
          isIdeWorkbenchSearchFocus(document.activeElement, hasGlobalModal, {
            sidecarOpen: store.sidecarOpen,
            activeWorkbenchTabKind: activeKind,
            hasWorkspaceScope: Boolean(scopeId),
          })
        ) {
          e.preventDefault()
          e.stopPropagation()
          requestIdeWorkspaceSearch()
        }
        return
      }

      if (hasGlobalModal) return

      // B1: Allow ⌘P Quick Open whenever a workspace is bound and no global modal is open.
      if (matches(e, bindingFor('ideQuickOpen'), isMac)) {
        if (scopeId) {
          e.preventDefault()
          e.stopPropagation()
          requestIdeQuickOpen()
        }
        return
      }

      if (e.key === 'Escape' && ideDiffMode && !contextMenu.open && !hasInlineEdit) {
        e.preventDefault()
        e.stopPropagation()
        setIdeDiffMode(false)
        requestAnimationFrame(() => surfaceRef.current?.focus())
        return
      }

      if (!isIdeWorkbenchSearchFocus(document.activeElement, false)) return

      if (matches(e, bindingFor('ideToggleDiff'), isMac) && effectiveActivePath && !isVirtual) {
        e.preventDefault()
        e.stopPropagation()
        setIdeDiffMode(!ideDiffMode)
      } else if (matches(e, bindingFor('ideGotoLine'), isMac) && effectiveActivePath && !ideDiffMode) {
        e.preventDefault()
        e.stopPropagation()
        surfaceRef.current?.openGotoLine()
      }
    }

    window.addEventListener('keydown', onWindowKeyDownCapture, true)
    return () => window.removeEventListener('keydown', onWindowKeyDownCapture, true)
  }, [
    scopeId,
    effectiveActivePath,
    isVirtual,
    ideDiffMode,
    setIdeDiffMode,
    requestIdeWorkspaceSearch,
    requestIdeQuickOpen,
    stagedDrop,
    trashConfirm,
    contextMenu.open,
    hasInlineEdit,
  ])

  useEffect(() => {
    if (!ideJumpTarget || !effectiveActivePath || !isMarkdownFile) return
    if (ideJumpTarget.path !== effectiveActivePath || ideJumpTarget.nonce === lastHandledJumpNonceRef.current) return
    lastHandledJumpNonceRef.current = ideJumpTarget.nonce
    const key = scopedPathKey(ideJumpTarget.path)
    setMarkdownModeByPath((prev) =>
      prev[key] === 'source' ? prev : { ...prev, [key]: 'source' },
    )
  }, [ideJumpTarget, effectiveActivePath, isMarkdownFile, scopedPathKey])

  // Auto-focus inline input and select filename stem (without extension) on rename.
  const inlineEditMode = inlineEdit?.mode ?? null
  const inlineEditParent = inlineEdit?.parentDir ?? ''
  const inlineEditTarget = inlineEdit?.targetRelPath ?? ''
  const inlineEditOrigName = inlineEdit?.originalName ?? ''
  useEffect(() => {
    if (!inlineEditMode) return
    requestAnimationFrame(() => {
      const inp = inlineInputRef.current
      if (!inp) return
      inp.focus()
      if (inlineEditMode === 'rename' && inlineEditOrigName) {
        const dot = inlineEditOrigName.lastIndexOf('.')
        const end = dot > 0 ? dot : inlineEditOrigName.length
        inp.setSelectionRange(0, end)
      }
    })
  }, [inlineEditMode, inlineEditParent, inlineEditTarget, inlineEditOrigName])

  const setActiveMarkdownMode = (mode: 'preview' | 'source') => {
    if (!effectiveActivePath) return
    const key = scopedPathKey(effectiveActivePath)
    setMarkdownModeByPath((prev) => ({ ...prev, [key]: mode }))
    if (mode === 'preview') setSelectedSnippet(null)
  }

  const handleMarkdownTabKeyDown = (e: React.KeyboardEvent<HTMLButtonElement>) => {
    if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
      e.preventDefault()
      const next = activeMarkdownMode === 'preview' ? 'source' : 'preview'
      setActiveMarkdownMode(next)
      if (next === 'preview') previewTabRef.current?.focus()
      else sourceTabRef.current?.focus()
    } else if (e.key === 'Home') {
      e.preventDefault()
      setActiveMarkdownMode('preview')
      previewTabRef.current?.focus()
    } else if (e.key === 'End') {
      e.preventDefault()
      setActiveMarkdownMode('source')
      sourceTabRef.current?.focus()
    }
  }

  const handleCloseTab = (path: string) => {
    setPendingFocusTarget((prev) => (prev?.path === path ? null : prev))
    const key = scopedPathKey(path)
    setMarkdownModeByPath((prev) => {
      if (!(key in prev)) return prev
      const next = { ...prev }
      delete next[key]
      return next
    })
    setCursorPosByPath((prev) => {
      if (!(key in prev)) return prev
      const next = { ...prev }
      delete next[key]
      return next
    })
    closeIdeTab(path)
  }

  const handleSave = async () => {
    if (!canSave || !activeSessionId || !scopeId || !effectiveActivePath) return
    if (isAiStreamingOutput) {
      pushToast({ tone: 'err', text: t('ide.aiStreamingBusySaveHint'), code: 'conflict' })
      return
    }
    await saveWorkspaceFile(activeSessionId, scopeId, effectiveActivePath)
  }

  const handlePaneKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.defaultPrevented) return
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's' && effectiveActivePath && !isVirtual) {
      e.preventDefault()
      if (canSave) void handleSave()
    }
  }

  const toggleDir = async (relDir: string) => {
    const nextOpen = toggleIdeExpandedDir(relDir)
    if (nextOpen && activeSessionId && scopeId && !workspaceFilesByKey[`${scopeId}:${relDir}`]) {
      await loadWorkspaceFiles(activeSessionId, scopeId, relDir)
    }
  }

  const handleManualRefreshTree = async () => {
    if (!activeSessionId || !scopeId || refreshingTree) return
    setRefreshingTree(true)
    try {
      await loadWorkspaceFiles(activeSessionId, scopeId, null)
      const openDirs = Object.entries(ideExpandedDirs).filter(([, open]) => open).map(([dir]) => dir)
      await Promise.all(openDirs.map((dir) => loadWorkspaceFiles(activeSessionId, scopeId, dir, { silent: true })))
      void loadIdeGitStatus(scopeId)
    } finally {
      if (mountedRef.current) setRefreshingTree(false)
    }
  }

  const activeSelectedSnippet =
    selectedSnippet && selectedSnippet.path === effectiveActivePath ? selectedSnippet : null

  const sendSnippetToComposer = useCallback(
    (snippet: Cm6SelectionSnippet, path: string, askAi: boolean) => {
      const refLine =
        snippet.startLine === snippet.endLine
          ? `${path}:${snippet.startLine}`
          : `${path}:${snippet.startLine}-${snippet.endLine}`
      const body = askAi
        ? `${t('ide.askAiSnippetPrefix', { ref: refLine })}\n\`\`\`\n${snippet.text}\n\`\`\`\n`
        : `\n\`${refLine}\`\n\`\`\`\n${snippet.text}\n\`\`\`\n`
      insertComposerText(body)
      setActiveView('chat')
      requestComposerFocus()
      setSelectedSnippet(null)
    },
    [insertComposerText, setActiveView, requestComposerFocus, t],
  )

  const handleQuoteSelection = () => {
    if (!effectiveActivePath || !activeSelectedSnippet) return
    sendSnippetToComposer(activeSelectedSnippet, effectiveActivePath, false)
  }

  const startInlineCreate = (kind: WorkspaceEntryKind, parentDir: string) => {
    if (!scopeId) return
    if (isAiStreamingOutput) {
      pushToast({ tone: 'err', text: t('ide.aiStreamingBusyActionHint'), code: 'conflict' })
      return
    }
    if (ideTreeCollapsed) setIdeTreeCollapsed(false)
    if (ideSidebarTab !== 'files') setIdeSidebarTab('files')
    if (parentDir) {
      setIdeExpandedDirs((prev) => ({ ...prev, [parentDir]: true }))
      if (activeSessionId && !workspaceFilesByKey[`${scopeId}:${parentDir}`]) {
        void loadWorkspaceFiles(activeSessionId, scopeId, parentDir, { silent: true })
      }
    }
    setInlineEdit({
      mode: kind === 'file' ? 'create_file' : 'create_dir',
      parentDir,
      value: '',
      error: null,
    })
  }

  const startInlineRename = (relPath: string, name: string) => {
    if (isAiStreamingOutput) {
      pushToast({ tone: 'err', text: t('ide.aiStreamingBusyActionHint'), code: 'conflict' })
      return
    }
    const slash = relPath.lastIndexOf('/')
    const parentDir = slash === -1 ? '' : relPath.slice(0, slash)
    setInlineEdit({
      mode: 'rename',
      parentDir,
      targetRelPath: relPath,
      originalName: name,
      value: name,
      error: null,
    })
  }

  const getSiblingNames = (parentDir: string): string[] => {
    if (!scopeId) return []
    return (workspaceFilesByKey[`${scopeId}:${parentDir}`] ?? []).map((e) => e.name)
  }

  const inlineErrorText = (err: InlineNameValidationError | null): string | null => {
    if (!err) return null
    if (err === 'empty') return t('ide.inlineNameEmpty')
    if (err === 'invalid_chars') return t('ide.inlineNameInvalid')
    if (err === 'protected') return t('ide.inlineNameProtected')
    return t('ide.inlineNameDuplicate')
  }

  const commitInlineEdit = async () => {
    if (!inlineEdit || !activeSessionId || !scopeId) return
    if (isAiStreamingOutput) {
      setInlineEdit(null)
      pushToast({ tone: 'err', text: t('ide.aiStreamingBusyActionHint'), code: 'conflict' })
      return
    }
    const check = validateInlineEntryName(
      inlineEdit.value,
      getSiblingNames(inlineEdit.parentDir),
      inlineEdit.originalName,
    )
    if (!check.ok) {
      setInlineEdit((prev) => (prev ? { ...prev, error: check.error } : null))
      return
    }
    const nextRelPath = inlineEdit.parentDir ? `${inlineEdit.parentDir}/${check.name}` : check.name
    const edit = inlineEdit
    setInlineEdit(null)
    if (edit.mode === 'rename' && edit.targetRelPath) {
      if (nextRelPath === edit.targetRelPath) return
      await renameWorkspaceEntry(activeSessionId, scopeId, edit.targetRelPath, nextRelPath)
    } else {
      await createWorkspaceEntry(
        activeSessionId,
        scopeId,
        nextRelPath,
        edit.mode === 'create_dir' ? 'directory' : 'file',
      )
    }
  }

  const copyTextToClipboard = async (text: string) => {
    try {
      if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text)
      }
      pushToast({ tone: 'ok', text: t('ide.pathCopiedToast') })
    } catch {
      pushToast({ tone: 'info', text: t('ide.pathCopiedToast') })
    }
  }

  const handleContextMenuAction = async (action: IdeTreeContextAction, target: IdeTreeContextTarget) => {
    if (!activeSessionId || !scopeId) return
    if (action === 'refresh') {
      void handleManualRefreshTree()
      return
    }
    if (action === 'collapse_all') {
      collapseAllIdeDirs()
      return
    }
    if (action === 'new_file') {
      startInlineCreate('file', target.kind === 'directory' ? target.relPath : target.kind === 'blank' ? target.relDir : '')
      return
    }
    if (action === 'new_folder') {
      startInlineCreate('directory', target.kind === 'directory' ? target.relPath : target.kind === 'blank' ? target.relDir : '')
      return
    }
    if (target.kind === 'blank') return

    if (action === 'view_diff') {
      await openWorkspaceFile(activeSessionId, scopeId, target.relPath)
      setIdeDiffMode(true)
    } else if (action === 'quote_to_ai') {
      insertComposerText(`\n\`${target.relPath}\`\n`)
      setActiveView('chat')
      requestComposerFocus()
    } else if (action === 'rename') {
      startInlineRename(target.relPath, target.name)
    } else if (action === 'copy_rel_path') {
      await copyTextToClipboard(target.relPath)
    } else if (action === 'copy_abs_path') {
      const base = workspaceRootDisplay.replace(/\/+$/, '')
      await copyTextToClipboard(base ? `${base}/${target.relPath}` : target.relPath)
    } else if (action === 'reveal_in_finder') {
      void revealWorkspaceFile(activeSessionId, scopeId, target.relPath)
    } else if (action === 'open_in_terminal') {
      const termTarget =
        target.kind === 'directory'
          ? target.relPath
          : target.relPath.includes('/')
            ? target.relPath.slice(0, target.relPath.lastIndexOf('/'))
            : '.'
      void openWorkspaceInTerminal(activeSessionId, scopeId, termTarget)
    } else if (action === 'trash') {
      if (isAiStreamingOutput) {
        pushToast({ tone: 'err', text: t('ide.aiStreamingBusyActionHint'), code: 'conflict' })
        return
      }
      const info = await inspectWorkspaceEntryForTrash(activeSessionId, scopeId, target.relPath)
      if (info && mountedRef.current) {
        setTrashConfirm({ info, trashing: false })
      }
    }
  }

  const handleConfirmTrash = async () => {
    if (!trashConfirm || !activeSessionId || !scopeId) return
    if (isAiStreamingOutput) {
      setTrashConfirm(null)
      pushToast({ tone: 'err', text: t('ide.aiStreamingBusyActionHint'), code: 'conflict' })
      return
    }
    setTrashConfirm((prev) => (prev ? { ...prev, trashing: true } : null))
    try {
      await trashWorkspaceEntry(activeSessionId, scopeId, trashConfirm.info.rel_path)
    } finally {
      if (mountedRef.current) setTrashConfirm(null)
    }
  }

  const handleCommitDrop = async (req: CommitDroppedImportRequest) => {
    const targetDir = stagedDrop?.target_rel_dir
    setCommittingDrop(true)
    try {
      await commitDroppedImport(req, targetDir)
    } finally {
      if (mountedRef.current) {
        setCommittingDrop(false)
        setStagedDrop(null)
      }
    }
  }

  const handleReloadFromDisk = async () => {
    if (!activeSessionId || !scopeId || !effectiveActivePath || isVirtual) return
    await reloadWorkspaceFilePreservingCandidate(activeSessionId, scopeId, effectiveActivePath)
  }

  const handleCopyCandidate = async () => {
    const text =
      (effectiveActivePath ? (ideDraftsByPath[effectiveActivePath] ?? candidateBackup) : null) ??
      activeContent
    try {
      if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text)
      }
      pushToast({ tone: 'ok', text: t('ide.candidateCopiedToast') })
    } catch {
      pushToast({ tone: 'info', text: t('ide.candidateCopiedToast') })
    }
  }

  const handleForceReapply = async () => {
    if (!activeSessionId || !scopeId || !effectiveActivePath || isVirtual) return
    await forceReapplyIdeCandidate(activeSessionId, scopeId, effectiveActivePath)
  }

  const handleReauthorizeWorkspace = async () => {
    if (!activeSessionId || reauthorizing || pickingWorkspace) return
    const startClient = useAppStore.getState().client
    const targetSessionId = activeSessionId
    setReauthorizing(true)
    try {
      const result = await pickAndBindWorkspace(targetSessionId)
      if (!mountedRef.current) return
      const cur = useAppStore.getState()
      if (cur.client !== startClient || cur.activeSessionId !== targetSessionId) return
      if (result && result.status === 'bound' && result.scope.kind !== 'unbound') {
        setIdeExpandedDirs({})
        seenTreeVersionRef.current = {
          key: `${targetSessionId}:${result.scope.scope_id}`,
          version: useAppStore.getState().workspaceTreeVersionByScope[result.scope.scope_id] ?? 0,
        }
        await loadWorkspaceFiles(targetSessionId, result.scope.scope_id, null)
      }
    } finally {
      if (mountedRef.current) setReauthorizing(false)
    }
  }

  const renderInlineInputRow = (depth: number) => {
    if (!inlineEdit) return null
    const errMsg = inlineErrorText(inlineEdit.error)
    return (
      <div
        key={`inline-${inlineEdit.mode}-${inlineEdit.parentDir}-${inlineEdit.targetRelPath ?? ''}`}
        style={{ paddingLeft: 8 + depth * 12 }}
        className="my-0.5 pr-1"
      >
        <input
          ref={inlineInputRef}
          type="text"
          value={inlineEdit.value}
          data-ide-inline-input={inlineEdit.mode}
          aria-invalid={Boolean(errMsg)}
          placeholder={
            inlineEdit.mode === 'create_dir' ? t('ide.newFolderPlaceholder') : t('ide.newFilePlaceholder')
          }
          onChange={(e) => {
            const val = e.target.value
            const check = validateInlineEntryName(val, getSiblingNames(inlineEdit.parentDir), inlineEdit.originalName)
            setInlineEdit((prev) =>
              prev ? { ...prev, value: val, error: check.ok ? null : check.error } : null,
            )
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault()
              void commitInlineEdit()
            } else if (e.key === 'Escape') {
              e.preventDefault()
              setInlineEdit(null)
            }
          }}
          onBlur={() => {
            if (!inlineEdit.value.trim() || inlineEdit.value.trim() === inlineEdit.originalName) {
              setInlineEdit(null)
            }
          }}
          className="h-[26px] w-full rounded-[6px] bg-inset px-2 text-[12px] text-ink ring-1 ring-line-strong outline-none"
        />
        {errMsg && (
          <p data-ide-inline-error className="mt-0.5 px-1 text-[11px] leading-snug text-red-ink">
            {errMsg}
          </p>
        )}
      </div>
    )
  }

  const renderDirChildren = (relDir: string, depth: number) => {
    if (!scopeId || !ideExpandedDirs[relDir]) return null
    const items = workspaceFilesByKey[`${scopeId}:${relDir}`] ?? []
    const creatingHere =
      inlineEdit &&
      (inlineEdit.mode === 'create_file' || inlineEdit.mode === 'create_dir') &&
      inlineEdit.parentDir === relDir
    return (
      <>
        {creatingHere && renderInlineInputRow(depth)}
        {items.map((entry) => renderEntryRow(entry, depth))}
      </>
    )
  }

  const renderEntryRow = (
    entry: { rel_path: string; name: string; is_dir: boolean; git_status?: string | null },
    depth: number,
  ) => {
    if (inlineEdit?.mode === 'rename' && inlineEdit.targetRelPath === entry.rel_path) {
      return (
        <div key={entry.rel_path}>
          {renderInlineInputRow(depth)}
          {entry.is_dir && renderDirChildren(entry.rel_path, depth + 1)}
        </div>
      )
    }
    const active = effectiveActivePath === entry.rel_path
    const isDropTarget =
      entry.is_dir && dragHoverState.active && !dragHoverState.isBlankArea && dragHoverState.targetDir === entry.rel_path

    return (
      <div key={entry.rel_path}>
        <button
          type="button"
          data-ide-tree-item={entry.rel_path}
          data-ide-drop-hover={isDropTarget ? 'true' : undefined}
          data-hex-drop={entry.is_dir && activeSessionId && scopeId ? 'ide_tree' : undefined}
          data-hex-session-id={entry.is_dir && activeSessionId ? activeSessionId : undefined}
          data-hex-scope-id={entry.is_dir && scopeId ? scopeId : undefined}
          data-hex-target-rel-dir={entry.is_dir ? entry.rel_path : undefined}
          style={{ paddingLeft: 8 + depth * 12 }}
          onClick={() => {
            if (entry.is_dir) void toggleDir(entry.rel_path)
            else if (activeSessionId && scopeId) {
              setPendingFocusTarget(null)
              void openWorkspaceFile(activeSessionId, scopeId, entry.rel_path)
            }
          }}
          onContextMenu={(e) => {
            if (!scopeId) return
            e.preventDefault()
            e.stopPropagation()
            setContextMenu({
              open: true,
              x: e.clientX,
              y: e.clientY,
              target: {
                kind: entry.is_dir ? 'directory' : 'file',
                relPath: entry.rel_path,
                name: entry.name,
              },
              returnFocusEl: e.currentTarget,
            })
          }}
          className={[
            'flex h-7 w-full cursor-pointer items-center gap-1.5 rounded-[6px] pr-2 text-left text-[12px] transition-colors',
            isDropTarget
              ? 'bg-accent-tint/40 text-ink ring-1 ring-inset ring-[var(--accent)]'
              : active
                ? 'bg-hover-2 font-medium text-ink'
                : 'text-ink-2 hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          {entry.is_dir ? (
            <Folder className="size-3.5 shrink-0 text-ink-3" />
          ) : (
            <FileTypeIcon name={entry.name} kind="file" size={14} />
          )}
          <span className="min-w-0 flex-1 truncate">{entry.name}</span>
          {entry.git_status && <span className="font-mono text-[10px] font-semibold text-ink-3">{entry.git_status}</span>}
        </button>
        {entry.is_dir && renderDirChildren(entry.rel_path, depth + 1)}
      </div>
    )
  }

  const creatingAtRoot =
    inlineEdit && (inlineEdit.mode === 'create_file' || inlineEdit.mode === 'create_dir') && inlineEdit.parentDir === ''

  return (
    <div
      data-slot="ide-editor-pane"
      data-hex-ide-workbench="true"
      onKeyDown={handlePaneKeyDown}
      className="flex h-full min-h-0 w-full flex-col bg-page text-ink"
    >
      {/* Top IDE Bar */}
      <div className="@container flex h-9 min-w-0 shrink-0 items-center justify-between gap-2 overflow-hidden border-b border-line-soft bg-surface px-2">
        <div className="flex min-w-0 flex-1 flex-nowrap items-center gap-1 overflow-x-auto">
          <IconButton
            data-ide-toggle-tree-btn
            label={`${ideTreeCollapsed ? t('ide.showTree') : t('ide.hideTree')} ${formatBinding(bindingFor('ideToggleTree'))}`}
            size="sm"
            onClick={() => setIdeTreeCollapsed(!ideTreeCollapsed)}
          >
            {ideTreeCollapsed ? <PanelLeftOpen className="size-3.5" /> : <PanelLeftClose className="size-3.5" />}
          </IconButton>

          {visibleOpenTabs.map((path) => {
            const active = effectiveActivePath === path
            const dirty = ideDraftsByPath[path] !== undefined && ideDraftsByPath[path] !== ideContentByPath[path]
            const base = path.split('/').pop() ?? path
            return (
              <div
                key={path}
                data-ide-tab={path}
                className={[
                  'inline-flex h-7 max-w-[180px] shrink-0 items-center gap-1.5 rounded-[6px] px-2 text-[11.5px]',
                  active ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover',
                ].join(' ')}
              >
                <button
                  type="button"
                  onClick={() => {
                    setPendingFocusTarget(null)
                    setIdeActivePath(path)
                  }}
                  className="flex min-w-0 cursor-pointer items-center gap-1.5 truncate"
                >
                  <FileTypeIcon name={base} kind="file" size={13} />
                  <span className="truncate">{base}</span>
                  {dirty && <span className="size-1.5 shrink-0 rounded-full bg-accent-strong" />}
                </button>
                <button
                  type="button"
                  aria-label={t('common.close')}
                  onClick={() => handleCloseTab(path)}
                  className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
                >
                  <X className="size-3" />
                </button>
              </div>
            )
          })}
        </div>

        <div className="ml-2 flex shrink-0 items-center gap-1.5">
          {effectiveActivePath && !isVirtual && (
            <div className="relative inline-flex">
              <IconButton
                size="sm"
                data-ide-toggle-diff-btn
                aria-pressed={ideDiffMode}
                label={`${ideDiffMode ? t('ide.closeDiff') : t('ide.toggleDiff')} ${formatBinding(bindingFor('ideToggleDiff'))}`}
                onClick={() => setIdeDiffMode(!ideDiffMode)}
                className={ideDiffMode ? 'bg-hover-2 text-ink ring-1 ring-line' : undefined}
              >
                <GitCompareArrows className="size-3.5" />
              </IconButton>
              {activeFileHasUncommittedChanges && !ideDiffMode && (
                <span
                  aria-hidden="true"
                  data-ide-diff-dirty-dot
                  className="pointer-events-none absolute top-1 right-1 size-[5px] rounded-full bg-[var(--accent)]"
                />
              )}
            </div>
          )}
          {activeSelectedSnippet && !ideDiffMode && (
            <ExpandableIconButton
              size="xs"
              variant="default"
              label={t('ide.quoteSelection')}
              icon={<MessageSquareQuote className="size-[13px]" />}
              data-ide-quote-btn
              onClick={handleQuoteSelection}
            />
          )}
          {activeSessionId && scopeId && (
            <>
              <ExpandableIconButton
                size="xs"
                variant="ghost"
                data-ide-open-dir-editor-btn
                label={t('projects.openInEditor')}
                icon={<ExternalLink className="size-[13px] shrink-0" />}
                onClick={() => void openWorkspaceInEditor(activeSessionId, scopeId, '.')}
              />
              <ExpandableIconButton
                size="xs"
                variant="ghost"
                data-ide-open-terminal-btn
                label={t('projects.openInTerminal')}
                icon={<Terminal className="size-[13px] shrink-0" />}
                onClick={() => void openWorkspaceInTerminal(activeSessionId, scopeId, '.')}
              />
            </>
          )}
          {effectiveActivePath && !isVirtual && activeSessionId && scopeId && (
            <>
              <ExpandableIconButton
                size="xs"
                variant="ghost"
                data-ide-reveal-finder-btn
                label={t('ide.revealInFinder')}
                icon={<FolderOpen className="size-[13px] shrink-0" />}
                onClick={() => void revealWorkspaceFile(activeSessionId, scopeId, effectiveActivePath)}
              />
              <ExpandableIconButton
                size="xs"
                variant="ghost"
                data-ide-open-with-btn
                label={t('ide.openWith')}
                icon={<ExternalLink className="size-[13px] shrink-0" />}
                onClick={() => void openWorkspaceFileWith(activeSessionId, scopeId, effectiveActivePath)}
              />
            </>
          )}
          {effectiveActivePath && !isVirtual && (
            <Button
              size="xs"
              variant={canSave ? 'primary' : 'default'}
              disabled={!canSave}
              loading={ideSavingPath === effectiveActivePath}
              title={isAiStreamingOutput ? t('ide.aiStreamingBusySaveHint') : undefined}
              data-ide-save-btn
              onClick={() => void handleSave()}
            >
              <Save className="size-3" />
              {t('common.save')}
            </Button>
          )}
        </div>
      </div>

      {/* D8.2 + V49 §5B AI Streaming Busy Banner (hidden during single-session approval-wait-only pauses) */}
      {isAiStreamingOutput && (
        <div
          role="status"
          data-ide-ai-busy-banner
          data-ide-busy-reason={currentSessionWaitingApproval ? 'sibling_active' : 'streaming'}
          className="flex items-center gap-2 border-b border-line border-l-2 border-l-[var(--orange)] bg-inset px-3 py-1.5 text-[12px] text-ink"
        >
          <span className="min-w-0 flex-1">
            {currentSessionWaitingApproval
              ? siblingBusySessionNames.length > 0
                ? t('ide.aiSiblingBusyWhileApprovalBannerNamed', {
                    sessions: siblingBusySessionNames.slice(0, 2).join(' · '),
                  })
                : t('ide.aiSiblingBusyWhileApprovalBanner')
              : t('ide.aiStreamingBusyBanner')}
          </span>
        </div>
      )}

      {/* Workspace Re-Authorization Banner */}
      {isWorkspaceUnauthorized && effectiveActivePath && (
        <div
          role="status"
          data-slot="ide-reauthorize-card"
          data-ide-error-code="unauthorized"
          className="flex flex-wrap items-center justify-between gap-2 border-b border-line bg-inset px-3 py-2 text-[12px] text-ink"
        >
          <span className="min-w-0 flex-1 text-ink-2">{t('ide.reauthDesc')}</span>
          <Button
            size="xs"
            variant="primary"
            loading={reauthorizing || pickingWorkspace}
            data-ide-reauthorize-btn
            onClick={() => void handleReauthorizeWorkspace()}
          >
            <FolderKey className="size-3 shrink-0" />
            {t('ide.reauthBtn')}
          </Button>
        </div>
      )}

      {/* V49 §7 Cross-Worktree / Branch-Changed Draft Warning Banner (Save disabled fail-closed) */}
      {checkoutWarning && effectiveActivePath && (
        <div
          role="alert"
          data-ide-checkout-warning-banner
          data-ide-checkout-warning-reason={checkoutWarning.reason}
          className="flex flex-wrap items-center justify-between gap-2 border-b border-line border-l-2 border-l-[var(--orange)] bg-inset px-3 py-2 text-[12px] text-ink"
        >
          <span className="min-w-0 flex-1">
            {checkoutWarning.missingInCheckout
              ? t('ide.checkoutChangedMissingDraftNotice', {
                  branch: checkoutWarning.branch || t('common.unknown'),
                })
              : checkoutWarning.reason === 'worktree_changed'
                ? t('ide.checkoutChangedWorktreeDraftNotice', {
                    branch: checkoutWarning.branch || t('common.unknown'),
                  })
                : t('ide.checkoutChangedBranchDraftNotice', {
                    branch: checkoutWarning.branch || t('common.unknown'),
                  })}
          </span>
          <div className="flex flex-wrap items-center gap-1.5">
            <Button size="xs" variant="default" data-ide-checkout-copy-draft onClick={() => void handleCopyCandidate()}>
              <Copy className="size-3" />
              {t('ide.copyCandidate')}
            </Button>
            {!checkoutWarning.missingInCheckout && (
              <Button size="xs" variant="default" data-ide-checkout-reload onClick={() => void handleReloadFromDisk()}>
                <RefreshCw className="size-3" />
                {t('ide.reloadDisk')}
              </Button>
            )}
            <Button size="xs" variant="ghost" data-ide-checkout-close-tab onClick={() => handleCloseTab(effectiveActivePath)}>
              <X className="size-3" />
              {t('common.close')}
            </Button>
          </div>
        </div>
      )}

      {/* INV-ADE-27 Conflict Recovery Bar */}
      {conflictMsg && (
        <div
          role="alert"
          data-ide-conflict-banner
          className="flex flex-wrap items-center justify-between gap-2 border-b border-line border-l-2 border-l-[var(--orange)] bg-inset px-3 py-2 text-[12px] text-ink"
        >
          <span className="min-w-0 flex-1">{conflictMsg}</span>
          <div className="flex flex-wrap items-center gap-1.5">
            <Button size="xs" variant="default" data-ide-conflict-reload onClick={() => void handleReloadFromDisk()}>
              <RefreshCw className="size-3" />
              {t('ide.reloadDisk')}
            </Button>
            <Button size="xs" variant="default" data-ide-conflict-copy onClick={() => void handleCopyCandidate()}>
              <Copy className="size-3" />
              {t('ide.copyCandidate')}
            </Button>
            <Button size="xs" variant="primary" data-ide-conflict-force-save onClick={() => void handleForceReapply()}>
              <Save className="size-3" />
              {t('ide.forceReapplySave')}
            </Button>
          </div>
        </div>
      )}

      {/* Preserved Candidate Backup Bar */}
      {!conflictMsg && !checkoutWarning && effectiveActivePath && candidateBackup !== null && (
        <div
          role="status"
          data-ide-candidate-backup-bar
          className="flex flex-wrap items-center justify-between gap-2 border-b border-line-soft bg-inset px-3 py-1.5 text-[11.5px] text-ink-2"
        >
          <span>{t('ide.candidatePreservedNotice')}</span>
          <div className="flex items-center gap-1.5">
            <Button
              size="xs"
              variant="default"
              data-ide-restore-candidate
              onClick={() => restoreIdeCandidate(effectiveActivePath)}
            >
              <RotateCcw className="size-3" />
              {t('ide.restoreCandidate')}
            </Button>
            <Button size="xs" variant="ghost" data-ide-copy-backup onClick={() => void handleCopyCandidate()}>
              <Copy className="size-3" />
              {t('ide.copyCandidate')}
            </Button>
            <IconButton label={t('common.close')} size="sm" onClick={() => dismissIdeCandidateBackup(effectiveActivePath)}>
              <X className="size-3" />
            </IconButton>
          </div>
        </div>
      )}

      {/* Honest File Error Banner */}
      {fileErrorMsg && !isWorkspaceUnauthorized && (
        <div
          role="alert"
          data-ide-file-error
          className="flex items-center justify-between gap-2 border-b border-line border-l-2 border-l-[var(--orange)] bg-inset px-3 py-2 text-[12px] text-ink"
        >
          <span>{fileErrorMsg}</span>
        </div>
      )}

      {/* Split Resizable FileTree + Editor */}
      <div ref={ideBodyRef} className="relative flex min-h-0 flex-1 overflow-hidden">
        {!ideTreeCollapsed && (
          <>
            <aside
              ref={treeContainerRef}
              tabIndex={-1}
              data-slot="ide-file-tree"
              data-hex-drop={activeSessionId && scopeId ? 'ide_tree' : undefined}
              data-hex-drop-blank="true"
              data-hex-session-id={activeSessionId ?? undefined}
              data-hex-scope-id={scopeId ?? undefined}
              data-hex-target-rel-dir=""
              style={{ width: `${treeWidth}px` }}
              onContextMenu={(e) => {
                if (!scopeId) return
                e.preventDefault()
                setContextMenu({
                  open: true,
                  x: e.clientX,
                  y: e.clientY,
                  target: { kind: 'blank', relDir: '' },
                  returnFocusEl: e.currentTarget,
                })
              }}
              className={[
                'relative flex shrink-0 flex-col bg-page p-2 outline-none transition-shadow',
                dragHoverState.active && dragHoverState.isBlankArea
                  ? 'ring-1 ring-inset ring-[var(--accent)]'
                  : '',
              ].join(' ')}
            >
              {/* Sidebar Tab Switcher: Files | Search */}
              <div
                role="tablist"
                data-slot="ide-sidebar-tabs"
                className="mb-1.5 flex h-7 shrink-0 items-center gap-0.5 rounded-[var(--r-sm)] bg-inset p-0.5 ring-1 ring-line-soft"
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={ideSidebarTab === 'files'}
                  data-ide-sidebar-tab="files"
                  onClick={() => setIdeSidebarTab('files')}
                  className={[
                    'hx-focus flex h-6 flex-1 cursor-pointer items-center justify-center gap-1 rounded-[5px] text-[11px] font-medium transition-colors',
                    ideSidebarTab === 'files'
                      ? 'bg-surface text-ink shadow-[var(--shadow-xs)]'
                      : 'text-ink-3 hover:text-ink',
                  ].join(' ')}
                >
                  <Folder className="size-3 shrink-0" />
                  <span className="truncate">{t('ide.filesTitle')}</span>
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={ideSidebarTab === 'search'}
                  data-ide-sidebar-tab="search"
                  onClick={() => {
                    // N3: Auto-focus workspace search input when switching to Search tab by click.
                    requestIdeWorkspaceSearch()
                  }}
                  className={[
                    'hx-focus flex h-6 flex-1 cursor-pointer items-center justify-center gap-1 rounded-[5px] text-[11px] font-medium transition-colors',
                    ideSidebarTab === 'search'
                      ? 'bg-surface text-ink shadow-[var(--shadow-xs)]'
                      : 'text-ink-3 hover:text-ink',
                  ].join(' ')}
                >
                  <Search className="size-3 shrink-0" />
                  <span className="truncate">{t('ide.searchTabTitle')}</span>
                </button>
              </div>

              {/* Files Tab Body (kept mounted via CSS hidden to preserve tree state & DOM focus anchors) */}
              <div className={ideSidebarTab === 'files' ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
              {/* Tree Top Toolbar (28px, 4 x 24px neutral IconButtons) */}
              <div
                data-slot="ide-tree-toolbar"
                className="mb-1.5 flex h-7 items-center justify-between gap-1 px-0.5"
              >
                <span className="min-w-0 flex-1 truncate text-[11px] font-medium text-ink-3">
                  {t('ide.filesTitle')}
                </span>
                <div className="flex shrink-0 items-center gap-0.5">
                  <IconButton
                    size="sm"
                    data-ide-tree-new-file
                    disabled={!scopeId || isAiStreamingOutput}
                    disabledReason={isAiStreamingOutput ? t('ide.aiStreamingBusyActionHint') : undefined}
                    label={t('ide.newFile')}
                    onClick={() => startInlineCreate('file', '')}
                    className="size-6"
                  >
                    <FilePlus className="size-3.5" />
                  </IconButton>
                  <IconButton
                    size="sm"
                    data-ide-tree-new-folder
                    disabled={!scopeId || isAiStreamingOutput}
                    disabledReason={isAiStreamingOutput ? t('ide.aiStreamingBusyActionHint') : undefined}
                    label={t('ide.newFolder')}
                    onClick={() => startInlineCreate('directory', '')}
                    className="size-6"
                  >
                    <FolderPlus className="size-3.5" />
                  </IconButton>
                  <IconButton
                    size="sm"
                    data-ide-tree-collapse-all
                    disabled={!scopeId}
                    label={t('ide.collapseAll')}
                    onClick={() => collapseAllIdeDirs()}
                    className="size-6"
                  >
                    <ChevronsDownUp className="size-3.5" />
                  </IconButton>
                  <IconButton
                    size="sm"
                    data-ide-tree-refresh
                    disabled={!scopeId}
                    label={t('ide.refreshTree')}
                    onClick={() => void handleManualRefreshTree()}
                    className="size-6"
                  >
                    <RefreshCw className={refreshingTree ? 'hx-spin size-3.5' : 'size-3.5'} />
                  </IconButton>
                </div>
              </div>

              <Input
                ref={filterInputRef}
                data-ide-tree-filter
                value={filterText}
                onChange={(e) => setFilterText(e.target.value)}
                placeholder={t('ide.filterFiles')}
                className="mb-2 h-7 text-[11.5px]"
              />

              <div className="min-h-0 flex-1 overflow-y-auto">
                {!scopeId ? (
                  <p className="px-2 py-4 text-center text-[11.5px] text-ink-3">{t('ide.unboundHint')}</p>
                ) : isWorkspaceUnauthorized ? (
                  <div
                    data-slot="ide-tree-reauth-notice"
                    className="flex flex-col items-start gap-2 rounded-[var(--r-sm)] bg-inset p-2.5 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
                  >
                    <p className="leading-snug">{t('ide.reauthTitle')}</p>
                    <Button
                      size="xs"
                      variant="default"
                      loading={reauthorizing || pickingWorkspace}
                      data-ide-tree-reauthorize-btn
                      onClick={() => void handleReauthorizeWorkspace()}
                    >
                      <FolderKey className="size-3 shrink-0" />
                      <span className="truncate">{t('ide.reauthBtn')}</span>
                    </Button>
                  </div>
                ) : filteredRootEntries.length === 0 && !creatingAtRoot ? (
                  <p className="px-2 py-4 text-center text-[11.5px] text-ink-3">{t('ide.emptyDir')}</p>
                ) : (
                  <>
                    {creatingAtRoot && renderInlineInputRow(0)}
                    {filteredRootEntries.map((entry) => renderEntryRow(entry, 0))}
                  </>
                )}
              </div>
              </div>

              {ideSidebarTab === 'search' && (
                <WorkspaceSearchPane
                  sessionId={activeSessionId}
                  scopeId={scopeId}
                  focusNonce={ideSearchFocusNonce}
                />
              )}

              {/* Finder Drag-In Floating Target Pill */}
              {dragHoverState.active && (
                <div
                  data-slot="ide-drop-hover-pill"
                  className="pointer-events-none absolute right-2 bottom-2 left-2 z-20 truncate rounded-[var(--r-pill)] bg-surface px-2.5 py-1 text-center font-mono text-[11px] text-ink shadow-[var(--shadow-raised)] ring-1 ring-[var(--accent)]"
                >
                  {t('ide.dropHintPill', { dir: dragHoverState.targetDir ? `${dragHoverState.targetDir}/` : '/' })}
                </div>
              )}
            </aside>

            <ResizeHandle
              label={t('ide.treeWidthLabel')}
              value={treeWidth}
              limits={IDE_TREE_LIMITS}
              direction={1}
              tipTitle={t('ide.hideTree')}
              tipBinding={bindingFor('ideToggleTree')}
              tipExtra={t('layout.doubleClickReset')}
              snapLabel={t('ide.snapCollapseTree')}
              onDrag={(r) => {
                if (!r.collapsed) setTreeWidth(r.width)
              }}
              onCommit={(r, startWidth) => {
                if (r.collapsed) {
                  persistTreeWidth(startWidth)
                  setIdeTreeCollapsed(true)
                } else {
                  persistTreeWidth(r.width)
                }
              }}
              onDoubleClick={() => persistTreeWidth(IDE_TREE_DEFAULT_WIDTH)}
              onToggle={() => setIdeTreeCollapsed(!ideTreeCollapsed)}
            />
          </>
        )}

        <div
          data-slot="ide-editor-repomap-stage"
          className={[
            'flex min-h-0 min-w-0 flex-1 overflow-hidden',
            ideBodyWidth > 0 && ideBodyWidth < 720 ? 'flex-col' : 'flex-row',
          ].join(' ')}
        >
        <div className="flex min-h-0 min-w-0 flex-1 flex-col bg-surface">
          {!effectiveActivePath ? (
            isWorkspaceUnauthorized ? (
              <div className="flex flex-1 flex-col items-center justify-center p-6">
                <div
                  role="status"
                  data-slot="ide-reauthorize-card"
                  data-ide-error-code="unauthorized"
                  className="flex w-full max-w-[380px] flex-col items-center gap-3 rounded-[var(--r-card)] bg-inset p-5 text-center shadow-[var(--shadow-card)] ring-1 ring-line-soft"
                >
                  <span
                    aria-hidden="true"
                    className="grid size-9 place-items-center rounded-[var(--r-sm)] bg-surface text-ink-2 shadow-[var(--shadow-xs)] ring-1 ring-line-soft"
                  >
                    <FolderKey className="size-4" />
                  </span>
                  <div className="flex flex-col gap-1">
                    <h3 className="text-[13.5px] font-semibold text-ink">{t('ide.reauthTitle')}</h3>
                    <p className="text-[12px] leading-relaxed text-ink-2">{t('ide.reauthDesc')}</p>
                  </div>
                  <Button
                    size="sm"
                    variant="primary"
                    loading={reauthorizing || pickingWorkspace}
                    data-ide-reauthorize-btn
                    onClick={() => void handleReauthorizeWorkspace()}
                  >
                    <FolderKey className="size-3.5 shrink-0" />
                    {t('ide.reauthBtn')}
                  </Button>
                </div>
              </div>
            ) : (
              <div className="flex flex-1 flex-col items-center justify-center gap-2 p-6 text-center text-[12.5px] text-ink-3">
                <span>{!scopeId ? t('ide.unboundHint') : t('ide.selectFileHint')}</span>
              </div>
            )
          ) : (
            <>
              <div className="flex h-7 shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-inset px-3 font-mono text-[11px] text-ink-3">
                <span className="min-w-0 truncate">{effectiveActivePath}</span>
                <div className="flex shrink-0 items-center gap-2">
                  {isMarkdownFile && !ideDiffMode && (
                    <div
                      role="tablist"
                      aria-label={effectiveActivePath}
                      data-slot="ide-markdown-mode-tabs"
                      className="inline-flex h-6 items-center gap-0.5 rounded-[var(--r-sm)] bg-surface/60 p-0.5 font-sans ring-1 ring-line-soft"
                    >
                      {(['preview', 'source'] as const).map((mode) => {
                        const selected = activeMarkdownMode === mode
                        const IconComp = mode === 'preview' ? Eye : Code2
                        return (
                          <button
                            key={mode}
                            ref={mode === 'preview' ? previewTabRef : sourceTabRef}
                            type="button"
                            role="tab"
                            aria-selected={selected}
                            tabIndex={selected ? 0 : -1}
                            data-ide-mode-tab={mode}
                            onClick={() => setActiveMarkdownMode(mode)}
                            onKeyDown={handleMarkdownTabKeyDown}
                            className={[
                              'hx-press hx-focus inline-flex h-5 cursor-pointer items-center gap-1 rounded-[6px] px-2 text-[11px] font-medium transition-colors',
                              selected
                                ? 'bg-surface text-ink shadow-[var(--shadow-xs)] ring-1 ring-line'
                                : 'text-ink-3 hover:text-ink',
                            ].join(' ')}
                          >
                            <IconComp className="size-3 shrink-0" aria-hidden="true" />
                            <span>{t(mode === 'preview' ? 'ide.modePreview' : 'ide.modeSource')}</span>
                          </button>
                        )
                      })}
                    </div>
                  )}
                  {activeLangInfo && activeLangInfo.id !== 'text' && (
                    <span data-ide-lang-badge={activeLangInfo.id} className="font-sans text-[10.5px] text-ink-3">
                      {activeLangInfo.label}
                    </span>
                  )}
                  {activeByteLength !== undefined && <span className="tabular-nums">{formatBytes(activeByteLength)}</span>}
                  {ideLoadingPath === effectiveActivePath && <Badge variant="neutral">{t('ide.loading')}</Badge>}
                  {isTruncated && <Badge variant="neutral">{t('ide.truncatedReadonly')}</Badge>}
                  {isVirtual && <Badge variant="neutral">{t('ide.previewOnly')}</Badge>}
                </div>
              </div>

              {ideDiffMode && !isVirtual ? (
                <Suspense
                  fallback={
                    <div className="flex flex-1 items-center justify-center bg-surface text-[12px] text-ink-3">
                      {t('ide.loading')}
                    </div>
                  }
                >
                  <LazyIdeDiffSurface
                    relPath={effectiveActivePath}
                    modifiedContent={activeContent}
                    gitDiffEntry={activeGitDiffEntry}
                    checkpointDiffEntry={activeCheckpointDiffEntry}
                    turnId={activeTurnDiff?.turn_id ?? null}
                    checkpointAvailable={Boolean(activeTurnDiff?.checkpoint_available)}
                    isLiveTurnRunning={isActiveTurnRunning}
                    revertingHunkKey={revertingHunkKey}
                    loading={diffLoading}
                    errorMessage={activeDiffError}
                    onRetry={() => {
                      setLoadedDiffKey('')
                      setDiffRetryNonce((n) => n + 1)
                    }}
                    onRevertHunk={(relPath, hunkIdx, expectedSha) => {
                      if (activeSessionId && activeTurnDiff?.turn_id) {
                        void revertTurnHunk(
                          activeSessionId,
                          activeTurnDiff.turn_id,
                          relPath,
                          hunkIdx,
                          expectedSha,
                        )
                      }
                    }}
                    onAskAiReview={(prompt) => {
                      insertComposerText(prompt)
                      setActiveView('chat')
                      requestComposerFocus()
                    }}
                    onOpenGitPanel={() => openWorkbenchTab('worktree')}
                    onClose={() => {
                      setIdeDiffMode(false)
                      requestAnimationFrame(() => surfaceRef.current?.focus())
                    }}
                  />
                </Suspense>
              ) : isMarkdownPreview ? (
                <div
                  ref={markdownPreviewRef}
                  role="tabpanel"
                  tabIndex={-1}
                  data-slot="ide-markdown-preview"
                  className="min-h-0 flex-1 overflow-y-auto overflow-x-auto bg-surface outline-none"
                >
                  <div className="mx-auto max-w-[780px]">
                    <MarkdownBody className="msg-body md-doc px-7 py-5">{activeContent}</MarkdownBody>
                  </div>
                </div>
              ) : (
                <div
                  ref={nonEditablePlaceholderRef}
                  tabIndex={-1}
                  data-slot="ide-editor-surface-shell"
                  className="flex min-h-0 flex-1 flex-col overflow-hidden bg-surface outline-none"
                >
                  <IdeCodeSurface
                    ref={surfaceRef}
                    scopeKey={scopeId ? `${scopeId}:${activeWorktreeId}` : 'virtual'}
                    relPath={effectiveActivePath}
                    value={activeContent}
                    byteLength={isDirty ? undefined : activeByteLength}
                    readOnly={isVirtual || isTruncated || expectedSha === null}
                    highlightedLine={highlightedLine}
                    jumpTarget={mergedJumpTarget}
                    diagnostics={activeFileDiagnostics}
                    wordWrap={wordWrap}
                    onToggleWordWrap={toggleWordWrap}
                    onChange={(next) => updateIdeDraft(effectiveActivePath, next)}
                    onSelectSnippet={(snippet) =>
                      setSelectedSnippet(snippet && effectiveActivePath ? { ...snippet, path: effectiveActivePath } : null)
                    }
                    onCursorChange={(pos) => {
                      if (!effectiveActivePath) return
                      const clamped = clampCursorToContent(pos, activeContent)
                      const key = scopedPathKey(effectiveActivePath)
                      setCursorPosByPath((prev) => {
                        const cur = prev[key]
                        if (cur && cur.line === clamped.line && cur.col === clamped.col) return prev
                        return { ...prev, [key]: clamped }
                      })
                    }}
                    onGuardChange={setLargeFileGuardActive}
                    onViewReady={handleViewReady}
                    onQuoteToChat={(snippet) => {
                      if (effectiveActivePath) sendSnippetToComposer(snippet, effectiveActivePath, false)
                    }}
                    onAskAi={(snippet) => {
                      if (effectiveActivePath) sendSnippetToComposer(snippet, effectiveActivePath, true)
                    }}
                    onGotoDefinition={
                      scopeId && activeSessionId && effectiveActivePath && !isVirtual
                        ? (pos) => {
                            setLspTriggerPos(pos)
                            void queryLspGotoDefinition(scopeId, effectiveActivePath, pos).then((locs) => {
                              void refreshLspHostStatus()
                              if (locs.length === 1) {
                                setLspPopoverOpen(false)
                                void openFileAtLocation(
                                  activeSessionId,
                                  scopeId,
                                  locs[0].rel_path,
                                  locs[0].range.start.line + 1,
                                  locs[0].range.start.character + 1,
                                )
                              } else {
                                setLspPopoverOpen(true)
                              }
                            })
                          }
                        : undefined
                    }
                    onSaveShortcut={() => {
                      if (canSave) void handleSave()
                    }}
                  />
                </div>
              )}
            </>
          )}
        </div>

        <RepoMapDrawer
          workspaceScopeId={scopeId}
          sessionId={activeSessionId}
          mentionedPaths={repoMapMentionedPaths}
          layout={ideBodyWidth > 0 ? (ideBodyWidth < 720 ? 'bottom' : 'inline') : undefined}
          onOpenPath={(relPath, line) => {
            if (activeSessionId && scopeId) {
              void openFileAtLocation(activeSessionId, scopeId, relPath, line ?? 1)
            }
          }}
        />
        </div>
      </div>

      {lspPopoverOpen && (
        <div className="px-3 pb-2">
          <LspSymbolHoverPopover
            open={lspPopoverOpen}
            workspaceScopeId={scopeId}
            relPath={effectiveActivePath}
            position={lspPosition}
            onClose={() => {
              setLspPopoverOpen(false)
              setLspTriggerPos(null)
            }}
            onNavigateLocation={(relPath, line, col) => {
              setLspPopoverOpen(false)
              setLspTriggerPos(null)
              if (activeSessionId && scopeId) {
                void openFileAtLocation(activeSessionId, scopeId, relPath, line, col)
              }
            }}
          />
        </div>
      )}

      {/* Collapsible Workspace Problems Panel */}
      {problemsOpen && (
        <WorkspaceProblemsPanel
          sessionId={activeSessionId}
          scopeId={scopeId}
          onClose={() => setProblemsOpen(false)}
        />
      )}

      {/* 24px Lightweight IDE Status Bar */}
      <IdeStatusBar
        branchName={gitStatus?.branch ?? (workspace.kind === 'git_repo' ? (workspace.branch ?? null) : null)}
        headOid={gitStatus?.head_oid ?? null}
        isGitRepo={isGitWorkspace}
        branchSlot={
          <BranchWorktreePopover
            sessionId={activeSessionId}
            scopeId={scopeId}
            workspace={workspace}
            isActiveTurnRunning={isActiveTurnRunning}
            hasUnsavedIdeDrafts={hasUnsavedIdeDrafts}
            onSaveAllDrafts={async () => {
              if (!activeSessionId || !scopeId) return true
              const dirtyPaths = visibleOpenTabs.filter(
                (p) =>
                  !p.startsWith('attached/') &&
                  ideDraftsByPath[p] !== undefined &&
                  ideDraftsByPath[p] !== ideContentByPath[p],
              )
              for (const p of dirtyPaths) {
                // B3: Strictly check 'saved' — abort on 'conflict' or 'failed'.
                const saveStatus = await saveWorkspaceFile(activeSessionId, scopeId, p)
                if (saveStatus !== 'saved') return false
              }
              return true
            }}
            onOpenSourceControl={() => openWorkbenchTab('worktree')}
          />
        }
        errorCount={diagErrorCount}
        warningCount={diagWarningCount}
        problemsOpen={problemsOpen}
        onToggleProblems={() => setProblemsOpen((v) => !v)}
        cursorLine={effectiveCursorPos.line}
        cursorCol={effectiveCursorPos.col}
        showCursor={isEditableCodeSurface}
        wordWrap={wordWrap}
        largeFileGuardActive={largeFileGuardActive}
        languageLabel={activeLangInfo?.label ?? null}
        hasActiveFile={Boolean(effectiveActivePath)}
        onOpenGotoLine={() => surfaceRef.current?.openGotoLine()}
        onToggleWordWrap={toggleWordWrap}
      />
      <div className="flex items-center justify-end gap-1.5 border-t border-line-soft bg-page px-2.5 py-1">
        <Button
          size="xs"
          variant={lspPopoverOpen ? 'primary' : 'ghost'}
          disabled={!scopeId || !effectiveActivePath}
          data-ide-lsp-hover-trigger
          onClick={() => {
            setLspTriggerPos(null)
            setLspPopoverOpen((v) => !v)
          }}
        >
          {t('p2a.lspPopoverTitle')}
        </Button>
        <Button
          size="xs"
          variant={repoMapDrawerOpen ? 'primary' : 'ghost'}
          disabled={!scopeId}
          data-ide-repomap-trigger
          onClick={() => setRepoMapDrawerOpen(!repoMapDrawerOpen)}
        >
          {t('p2a.repoMapTitle')}
        </Button>
      </div>

      {/* Quick Open Modal (⌘P / Ctrl+P) */}
      <QuickOpenModal
        open={quickOpenVisible}
        onOpenChange={(next) => {
          if (next) {
            quickOpenSelectedRef.current = false
            setPendingFocusTarget(null)
          } else if (!quickOpenSelectedRef.current) {
            requestAnimationFrame(() => {
              if (!mountedRef.current) return
              const active = document.activeElement
              if (active && active !== document.body && active !== document.documentElement) return
              if (isMarkdownPreview) {
                markdownPreviewRef.current?.focus({ preventScroll: true })
              } else if (surfaceRef.current?.getView()) {
                surfaceRef.current.focus()
              } else if (treeContainerRef.current) {
                treeContainerRef.current.focus({ preventScroll: true })
              }
            })
          }
          setQuickOpenVisible(next)
        }}
        sessionId={activeSessionId}
        scopeId={scopeId}
        onFileOpened={handleQuickOpenFileOpened}
      />

      {/* D37 Tree Context Menu */}
      <IdeTreeContextMenu
        open={contextMenu.open}
        x={contextMenu.x}
        y={contextMenu.y}
        target={contextMenu.target}
        returnFocusEl={contextMenu.returnFocusEl}
        aiBusy={isAiStreamingOutput}
        aiBusyHint={t('ide.aiStreamingBusyActionHint')}
        onAction={(action, target) => void handleContextMenuAction(action, target)}
        onClose={() => setContextMenu((prev) => ({ ...prev, open: false }))}
      />

      {/* Native Two-Step System Trash Confirmation */}
      <IdeTrashConfirmModal
        info={trashConfirm?.info ?? null}
        trashing={trashConfirm?.trashing ?? false}
        onConfirm={() => void handleConfirmTrash()}
        onCancel={() => setTrashConfirm(null)}
      />

      {/* Two-Stage Finder Drag-In Conflict Modal */}
      <IdeDropConflictModal
        staged={stagedDrop}
        committing={committingDrop}
        onCommit={(req) => void handleCommitDrop(req)}
        onCancel={() => setStagedDrop(null)}
      />
    </div>
  )
}
