// D29-8 + D30-4 + P0-10 Lazy-loaded Built-in Project IDE Editor Pane (2 MiB Chunked + CAS Recovery).
// Wires `ListWorkspaceFiles`, `ReadWorkspaceFile`/`ReadWorkspaceFileChunk`, and
// `WriteWorkspaceFile`/3-phase chunked write with mandatory `session_id`, `scope_id`, and `expected_sha256` CAS.
// On `Conflict` (INV-ADE-27), NEVER discards user's edited buffer: offers Reload (preserving backup),
// Copy candidate edits, and explicit Force Save against refreshed SHA-256.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  Code2, Copy, ExternalLink, Eye, Folder, FolderKey, FolderOpen, MessageSquareQuote,
  PanelLeftClose, PanelLeftOpen, RefreshCw, RotateCcw, Save, Terminal, X,
} from 'lucide-react'
import { useAppStore } from '@/store'
import { formatBytes } from '@/lib/formatBytes'
import { inferIdeLanguageInfo, isMarkdownPath } from '@/lib/codeHighlight'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { MarkdownBody } from '@/components/MarkdownBody'
import { IdeCodeSurface } from './IdeCodeSurface'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import { Badge } from '@/components/ui/badge'

export default function IdeEditorPane() {
  const { t } = useTranslation()
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const sessions = useAppStore((s) => s.sessions)
  const snapshots = useAppStore((s) => s.snapshots)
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
  const ideFileErrorByPath = useAppStore((s) => s.ideFileErrorByPath)
  const ideTruncatedByPath = useAppStore((s) => s.ideTruncatedByPath)
  const ideLoadingPath = useAppStore((s) => s.ideLoadingPath)
  const ideSavingPath = useAppStore((s) => s.ideSavingPath)
  const ideJumpTarget = useAppStore((s) => s.ideJumpTarget)

  const loadWorkspaceFiles = useAppStore((s) => s.loadWorkspaceFiles)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile)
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
  const insertComposerText = useAppStore((s) => s.insertComposerText)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const pushToast = useAppStore((s) => s.pushToast)

  const [treeCollapsed, setTreeCollapsed] = useState(false)
  const [filterText, setFilterText] = useState('')
  const [expandedDirs, setExpandedDirs] = useState<Record<string, boolean>>({})
  const [selectedSnippet, setSelectedSnippet] = useState<{ path: string; startLine: number; endLine: number; text: string } | null>(null)
  const [markdownModeByPath, setMarkdownModeByPath] = useState<Record<string, 'preview' | 'source'>>({})
  const [reauthorizing, setReauthorizing] = useState(false)
  const mountedRef = useRef(true)
  const expandedDirsRef = useRef<Record<string, boolean>>({})
  const seenTreeVersionRef = useRef<{ key: string; version: number }>({ key: '', version: 0 })
  const fallbackRefreshTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const previewTabRef = useRef<HTMLButtonElement | null>(null)
  const sourceTabRef = useRef<HTMLButtonElement | null>(null)
  const lastHandledJumpNonceRef = useRef<number | null>(null)

  useEffect(() => { expandedDirsRef.current = expandedDirs }, [expandedDirs])
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false } }, [])

  const workspace = activeSessionId
    ? (snapshots[activeSessionId]?.summary.workspace ??
        sessions.find((s) => s.session_id === activeSessionId)?.workspace ??
        ({ kind: 'unbound' as const }))
    : ({ kind: 'unbound' as const })
  const scopeId = workspace.kind !== 'unbound' ? workspace.scope_id : null
  const treeScopeKey = activeSessionId && scopeId ? `${activeSessionId}:${scopeId}` : ''
  const workspaceTreeVersion = scopeId ? (workspaceTreeVersionByScope[scopeId] ?? 0) : 0

  useEffect(() => {
    if (!activeSessionId || !scopeId) {
      seenTreeVersionRef.current = { key: '', version: 0 }
      return
    }
    const curVersion = useAppStore.getState().workspaceTreeVersionByScope[scopeId] ?? 0
    seenTreeVersionRef.current = { key: `${activeSessionId}:${scopeId}`, version: curVersion }
    void loadWorkspaceFiles(activeSessionId, scopeId, null)
  }, [activeSessionId, scopeId, loadWorkspaceFiles])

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
    effectiveActivePath && isMarkdownFile ? (markdownModeByPath[effectiveActivePath] ?? 'preview') : 'source'
  const isMarkdownPreview = isMarkdownFile && activeMarkdownMode === 'preview'
  const activeLangInfo = useMemo(() => (effectiveActivePath ? inferIdeLanguageInfo(effectiveActivePath) : null), [effectiveActivePath])

  useEffect(() => {
    if (!ideJumpTarget || !effectiveActivePath || !isMarkdownFile) return
    if (ideJumpTarget.path !== effectiveActivePath || ideJumpTarget.nonce === lastHandledJumpNonceRef.current) return
    lastHandledJumpNonceRef.current = ideJumpTarget.nonce
    setMarkdownModeByPath((prev) =>
      prev[ideJumpTarget.path] === 'source' ? prev : { ...prev, [ideJumpTarget.path]: 'source' },
    )
  }, [ideJumpTarget, effectiveActivePath, isMarkdownFile])

  const setActiveMarkdownMode = (mode: 'preview' | 'source') => {
    if (!effectiveActivePath) return
    setMarkdownModeByPath((prev) => ({ ...prev, [effectiveActivePath]: mode }))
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
    setMarkdownModeByPath((prev) => {
      if (!(path in prev)) return prev
      const next = { ...prev }
      delete next[path]
      return next
    })
    closeIdeTab(path)
  }

  const handlePaneKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.defaultPrevented) return
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's' && effectiveActivePath && !isVirtual) {
      e.preventDefault()
      if (canSave) void handleSave()
    }
  }

  const toggleDir = async (relDir: string) => {
    const nextOpen = !expandedDirs[relDir]
    setExpandedDirs((prev) => ({ ...prev, [relDir]: nextOpen }))
    if (nextOpen && activeSessionId && scopeId && !workspaceFilesByKey[`${scopeId}:${relDir}`]) {
      await loadWorkspaceFiles(activeSessionId, scopeId, relDir)
    }
  }

  const activeSelectedSnippet =
    selectedSnippet && selectedSnippet.path === effectiveActivePath ? selectedSnippet : null

  const handleQuoteSelection = () => {
    if (!effectiveActivePath || !activeSelectedSnippet) return
    const refLine =
      activeSelectedSnippet.startLine === activeSelectedSnippet.endLine
        ? `${effectiveActivePath}:${activeSelectedSnippet.startLine}`
        : `${effectiveActivePath}:${activeSelectedSnippet.startLine}-${activeSelectedSnippet.endLine}`
    insertComposerText(`\n\`${refLine}\`\n\`\`\`\n${activeSelectedSnippet.text}\n\`\`\`\n`)
    setActiveView('chat')
    setSelectedSnippet(null)
  }

  const handleSave = async () => {
    if (!canSave || !activeSessionId || !scopeId || !effectiveActivePath) return
    await saveWorkspaceFile(activeSessionId, scopeId, effectiveActivePath)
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
        setExpandedDirs({})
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

  const renderDirChildren = (relDir: string, depth: number) => {
    if (!scopeId || !expandedDirs[relDir]) return null
    const items = workspaceFilesByKey[`${scopeId}:${relDir}`] ?? []
    return items.map((entry) => renderEntryRow(entry, depth))
  }

  const renderEntryRow = (entry: { rel_path: string; name: string; is_dir: boolean; git_status?: string | null }, depth: number) => {
    const active = effectiveActivePath === entry.rel_path
    return (
      <div key={entry.rel_path}>
        <button
          type="button"
          data-ide-tree-item={entry.rel_path}
          style={{ paddingLeft: 8 + depth * 12 }}
          onClick={() => {
            if (entry.is_dir) void toggleDir(entry.rel_path)
            else if (activeSessionId && scopeId) void openWorkspaceFile(activeSessionId, scopeId, entry.rel_path)
          }}
          className={[
            'flex h-7 w-full cursor-pointer items-center gap-1.5 rounded-[6px] pr-2 text-left text-[12px] transition-colors',
            active ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          {entry.is_dir ? <Folder className="size-3.5 shrink-0 text-ink-3" /> : <FileTypeIcon name={entry.name} kind="file" size={14} />}
          <span className="min-w-0 flex-1 truncate">{entry.name}</span>
          {entry.git_status && <span className="font-mono text-[10px] font-semibold text-ink-3">{entry.git_status}</span>}
        </button>
        {entry.is_dir && renderDirChildren(entry.rel_path, depth + 1)}
      </div>
    )
  }

  return (
    <div
      data-slot="ide-editor-pane"
      onKeyDown={handlePaneKeyDown}
      className="flex h-full min-h-0 w-full flex-col bg-page text-ink"
    >
      {/* Top IDE Bar */}
      <div className="@container flex h-9 min-w-0 shrink-0 items-center justify-between gap-2 overflow-hidden border-b border-line-soft bg-surface px-2">
        <div className="flex min-w-0 flex-1 flex-nowrap items-center gap-1 overflow-x-auto">
          <IconButton label={treeCollapsed ? t('ide.showTree') : t('ide.hideTree')} size="sm" onClick={() => setTreeCollapsed((v) => !v)}>
            {treeCollapsed ? <PanelLeftOpen className="size-3.5" /> : <PanelLeftClose className="size-3.5" />}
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
                <button type="button" onClick={() => setIdeActivePath(path)} className="flex min-w-0 cursor-pointer items-center gap-1.5 truncate">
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
          {activeSelectedSnippet && (
            <Button size="xs" variant="default" data-ide-quote-btn onClick={handleQuoteSelection}>
              <MessageSquareQuote className="size-3" />
              {t('ide.quoteSelection')}
            </Button>
          )}
          {activeSessionId && scopeId && (
            <>
              <Button size="xs" variant="ghost" data-ide-open-dir-editor-btn aria-label={t('projects.openInEditor')} title={t('projects.openInEditor')} onClick={() => void openWorkspaceInEditor(activeSessionId, scopeId, '.')}>
                <ExternalLink className="size-3 shrink-0" />
                <span className="hidden @[560px]:inline">{t('projects.openInEditor')}</span>
              </Button>
              <Button size="xs" variant="ghost" data-ide-open-terminal-btn aria-label={t('projects.openInTerminal')} title={t('projects.openInTerminal')} onClick={() => void openWorkspaceInTerminal(activeSessionId, scopeId, '.')}>
                <Terminal className="size-3 shrink-0" />
                <span className="hidden @[560px]:inline">{t('projects.openInTerminal')}</span>
              </Button>
            </>
          )}
          {effectiveActivePath && !isVirtual && activeSessionId && scopeId && (
            <>
              <Button size="xs" variant="ghost" data-ide-reveal-finder-btn aria-label={t('ide.revealInFinder')} title={t('ide.revealInFinder')} onClick={() => void revealWorkspaceFile(activeSessionId, scopeId, effectiveActivePath)}>
                <FolderOpen className="size-3 shrink-0" />
                <span className="hidden @[560px]:inline">{t('ide.revealInFinder')}</span>
              </Button>
              <Button size="xs" variant="ghost" data-ide-open-with-btn aria-label={t('ide.openWith')} title={t('ide.openWith')} onClick={() => void openWorkspaceFileWith(activeSessionId, scopeId, effectiveActivePath)}>
                <ExternalLink className="size-3 shrink-0" />
                <span className="hidden @[560px]:inline">{t('ide.openWith')}</span>
              </Button>
            </>
          )}
          {effectiveActivePath && !isVirtual && (
            <Button size="xs" variant={canSave ? 'primary' : 'default'} disabled={!canSave} loading={ideSavingPath === effectiveActivePath} data-ide-save-btn onClick={() => void handleSave()}>
              <Save className="size-3" />
              {t('common.save')}
            </Button>
          )}
        </div>
      </div>

      {/* Workspace Re-Authorization Banner */}
      {isWorkspaceUnauthorized && effectiveActivePath && (
        <div
          role="status"
          data-slot="ide-reauthorize-card"
          data-ide-error-code="unauthorized"
          className="flex flex-wrap items-center justify-between gap-2 border-b border-line bg-inset px-3 py-2 text-[12px] text-ink"
        >
          <span className="min-w-0 flex-1 text-ink-2">{t('ide.reauthDesc')}</span>
          <Button size="xs" variant="primary" loading={reauthorizing || pickingWorkspace} data-ide-reauthorize-btn onClick={() => void handleReauthorizeWorkspace()}>
            <FolderKey className="size-3 shrink-0" />
            {t('ide.reauthBtn')}
          </Button>
        </div>
      )}

      {/* INV-ADE-27 Conflict Recovery Bar — D37 2px --orange accent, NEVER overwrites user's candidate edits */}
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

      {/* Preserved Candidate Backup Bar after reloading latest disk version */}
      {!conflictMsg && effectiveActivePath && candidateBackup !== null && (
        <div
          role="status"
          data-ide-candidate-backup-bar
          className="flex flex-wrap items-center justify-between gap-2 border-b border-line-soft bg-inset px-3 py-1.5 text-[11.5px] text-ink-2"
        >
          <span>{t('ide.candidatePreservedNotice')}</span>
          <div className="flex items-center gap-1.5">
            <Button size="xs" variant="default" data-ide-restore-candidate onClick={() => restoreIdeCandidate(effectiveActivePath)}>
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

      {/* Honest File Error Banner (e.g. > 2 MiB rejected cleanly without silent truncation) */}
      {fileErrorMsg && !isWorkspaceUnauthorized && (
        <div
          role="alert"
          data-ide-file-error
          className="flex items-center justify-between gap-2 border-b border-line border-l-2 border-l-[var(--orange)] bg-inset px-3 py-2 text-[12px] text-ink"
        >
          <span>{fileErrorMsg}</span>
        </div>
      )}

      {/* Split FileTree + Editor */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {!treeCollapsed && (
          <aside className="flex w-[200px] shrink-0 flex-col border-r border-line-soft bg-page p-2">
            <Input value={filterText} onChange={(e) => setFilterText(e.target.value)} placeholder={t('ide.filterFiles')} className="mb-2 h-7 text-[11.5px]" />
            <div className="min-h-0 flex-1 overflow-y-auto">
              {!scopeId ? (
                <p className="px-2 py-4 text-center text-[11.5px] text-ink-3">{t('ide.unboundHint')}</p>
              ) : isWorkspaceUnauthorized ? (
                <div data-slot="ide-tree-reauth-notice" className="flex flex-col items-start gap-2 rounded-[var(--r-sm)] bg-inset p-2.5 text-[11.5px] text-ink-2 ring-1 ring-line-soft">
                  <p className="leading-snug">{t('ide.reauthTitle')}</p>
                  <Button size="xs" variant="default" loading={reauthorizing || pickingWorkspace} data-ide-tree-reauthorize-btn onClick={() => void handleReauthorizeWorkspace()}>
                    <FolderKey className="size-3 shrink-0" />
                    <span className="truncate">{t('ide.reauthBtn')}</span>
                  </Button>
                </div>
              ) : filteredRootEntries.length === 0 ? (
                <p className="px-2 py-4 text-center text-[11.5px] text-ink-3">{t('ide.emptyDir')}</p>
              ) : (
                filteredRootEntries.map((entry) => renderEntryRow(entry, 0))
              )}
            </div>
          </aside>
        )}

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
                  <span aria-hidden="true" className="grid size-9 place-items-center rounded-[var(--r-sm)] bg-surface text-ink-2 shadow-[var(--shadow-xs)] ring-1 ring-line-soft">
                    <FolderKey className="size-4" />
                  </span>
                  <div className="flex flex-col gap-1">
                    <h3 className="text-[13.5px] font-semibold text-ink">{t('ide.reauthTitle')}</h3>
                    <p className="text-[12px] leading-relaxed text-ink-2">{t('ide.reauthDesc')}</p>
                  </div>
                  <Button size="sm" variant="primary" loading={reauthorizing || pickingWorkspace} data-ide-reauthorize-btn onClick={() => void handleReauthorizeWorkspace()}>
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
                  {isMarkdownFile && (
                    <div role="tablist" aria-label={effectiveActivePath} data-slot="ide-markdown-mode-tabs" className="inline-flex h-6 items-center gap-0.5 rounded-[var(--r-sm)] bg-surface/60 p-0.5 font-sans ring-1 ring-line-soft">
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
                              selected ? 'bg-surface text-ink shadow-[var(--shadow-xs)] ring-1 ring-line' : 'text-ink-3 hover:text-ink',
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
                    <span data-ide-lang-badge={activeLangInfo.id} className="font-sans text-[10.5px] text-ink-3">{activeLangInfo.label}</span>
                  )}
                  {activeByteLength !== undefined && <span className="tabular-nums">{formatBytes(activeByteLength)}</span>}
                  {ideLoadingPath === effectiveActivePath && <Badge variant="neutral">{t('ide.loading')}</Badge>}
                  {isTruncated && <Badge variant="neutral">{t('ide.truncatedReadonly')}</Badge>}
                  {isVirtual && <Badge variant="neutral">{t('ide.previewOnly')}</Badge>}
                </div>
              </div>
              {isMarkdownPreview ? (
                <div role="tabpanel" tabIndex={-1} data-slot="ide-markdown-preview" className="min-h-0 flex-1 overflow-y-auto overflow-x-auto bg-surface outline-none">
                  <div className="mx-auto max-w-[780px]">
                    <MarkdownBody className="msg-body md-doc px-7 py-5">{activeContent}</MarkdownBody>
                  </div>
                </div>
              ) : (
                <IdeCodeSurface
                  relPath={effectiveActivePath}
                  value={activeContent}
                  byteLength={isDirty ? undefined : activeByteLength}
                  readOnly={isVirtual || isTruncated || expectedSha === null}
                  highlightedLine={highlightedLine}
                  jumpTarget={ideJumpTarget}
                  onChange={(next) => updateIdeDraft(effectiveActivePath, next)}
                  onSelectSnippet={(snippet) =>
                    setSelectedSnippet(snippet && effectiveActivePath ? { ...snippet, path: effectiveActivePath } : null)
                  }
                  onSaveShortcut={() => {
                    if (canSave) void handleSave()
                  }}
                />
              )}
            </>
          )}
        </div>
      </div>
    </div>
  )
}
