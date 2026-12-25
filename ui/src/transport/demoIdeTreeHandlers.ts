// DemoTransport offline handlers for V38 IDE Tree CRUD, Two-Step System Trash,
// Two-Stage Finder Drag-In (CAS Overwrite + KeepBoth + Skip), and Working-Tree Git Diff.
import type {
  CommandRequest,
  CommandResponse,
  CommitDroppedImportRequest,
  CommitDroppedImportResult,
  DiffFileEntry,
  DiffHunk,
  GitFileStatusKind,
  GitStatusEntry,
  QueryRequest,
  QueryResponse,
  SessionId,
  StageDroppedImportResult,
  StagedDropConflict,
  WorkspaceFileEntry,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import {
  ProtocolErrorException,
  type DesktopFileActionArgs,
  type IdeDropStagedHandler,
  type NativeDragHoverEvent,
  type NativeDragHoverHandler,
} from './client'
import { sha256HexBytes } from './demoAdeP0Handlers'

export interface DemoWorkspaceFileRecord {
  rel_path: string
  content_utf8: string
  sha256: string
  git_status?: string | null
}

export interface DemoStagedDropBatch {
  batchId: string
  sessionId: SessionId
  scopeId: WorkspaceScopeId
  targetRelDir: string
  incomingFiles: Array<{ relPath: string; contentUtf8: string }>
  conflicts: StagedDropConflict[]
  skippedProtectedCount: number
  skippedSymlinkCount: number
}

export interface DemoIdeTreeState {
  extraDirs: Set<string>
  baselineByPath: Map<string, string>
  stagedDrops: Map<string, DemoStagedDropBatch>
  hoverHandlers: Set<NativeDragHoverHandler>
  dropStagedHandlers: Set<IdeDropStagedHandler>
}

export function createDemoIdeTreeState(initialFiles: readonly DemoWorkspaceFileRecord[]): DemoIdeTreeState {
  const baselineByPath = new Map<string, string>()
  for (const f of initialFiles) {
    baselineByPath.set(f.rel_path, f.content_utf8)
  }
  return {
    extraDirs: new Set<string>(),
    baselineByPath,
    stagedDrops: new Map<string, DemoStagedDropBatch>(),
    hoverHandlers: new Set<NativeDragHoverHandler>(),
    dropStagedHandlers: new Set<IdeDropStagedHandler>(),
  }
}

export interface DemoIdeTreeContext {
  state: DemoIdeTreeState
  workspaceFiles: DemoWorkspaceFileRecord[]
  nextId: (prefix: string) => string
  nowMs: () => number
}

const utf8Encoder = new TextEncoder()

function fail(code: 'validation_failed' | 'conflict' | 'not_found' | 'unauthorized', message: string): never {
  throw new ProtocolErrorException({
    code,
    message,
    retryable: code === 'conflict',
    recovery_action: { kind: 'none' },
  })
}

function normalizeRelPath(raw: string): string {
  const cleaned = raw.trim().replace(/^\/+|\/+$/g, '')
  if (!cleaned || cleaned === '.' || cleaned === '..' || cleaned.includes('\\') || cleaned.includes('..')) {
    fail('validation_failed', `Invalid workspace relative path: ${raw}`)
  }
  const segs = cleaned.split('/')
  if (segs.some((s) => !s || s === '.' || s === '..' || s.toLowerCase() === '.git')) {
    fail('unauthorized', `Protected or invalid workspace path: ${raw}`)
  }
  return segs.join('/')
}

function makeKeepBothPath(relPath: string, existingSet: ReadonlySet<string>): string {
  if (!existingSet.has(relPath)) return relPath
  const slash = relPath.lastIndexOf('/')
  const dir = slash === -1 ? '' : relPath.slice(0, slash + 1)
  const fileName = slash === -1 ? relPath : relPath.slice(slash + 1)
  const dot = fileName.lastIndexOf('.')
  const stem = dot > 0 ? fileName.slice(0, dot) : fileName
  const ext = dot > 0 ? fileName.slice(dot) : ''
  for (let i = 1; i <= 999; i += 1) {
    const candidate = `${dir}${stem} (${i})${ext}`
    if (!existingSet.has(candidate)) return candidate
  }
  return `${dir}${stem} (${Date.now()})${ext}`
}

function computeSimpleDiffHunk(original: string, modified: string): { hunks: DiffHunk[]; added: number; removed: number } {
  if (original === modified) return { hunks: [], added: 0, removed: 0 }
  const origLines = original.split('\n')
  const modLines = modified.split('\n')
  let prefix = 0
  while (prefix < origLines.length && prefix < modLines.length && origLines[prefix] === modLines[prefix]) {
    prefix += 1
  }
  let suffix = 0
  while (
    suffix < origLines.length - prefix &&
    suffix < modLines.length - prefix &&
    origLines[origLines.length - 1 - suffix] === modLines[modLines.length - 1 - suffix]
  ) {
    suffix += 1
  }
  const removedLines = origLines.slice(prefix, origLines.length - suffix)
  const addedLines = modLines.slice(prefix, modLines.length - suffix)
  const oldStart = prefix + 1
  const newStart = prefix + 1
  const header = `@@ -${oldStart},${removedLines.length} +${newStart},${addedLines.length} @@`
  const lines = [
    ...removedLines.map((text, idx) => ({
      kind: 'removed' as const,
      old_line: oldStart + idx,
      new_line: null,
      text,
    })),
    ...addedLines.map((text, idx) => ({
      kind: 'added' as const,
      old_line: null,
      new_line: newStart + idx,
      text,
    })),
  ]
  return {
    hunks: [
      {
        hunk_id: `hunk-${oldStart}-${newStart}`,
        header,
        lines,
      },
    ],
    added: addedLines.length,
    removed: removedLines.length,
  }
}

function gitStatusKindFromCode(code: string | null | undefined): GitFileStatusKind | null {
  if (code === 'M') return 'modified'
  if (code === 'A') return 'added'
  if (code === 'D') return 'deleted'
  if (code === '?') return 'untracked'
  return null
}

export function listDemoWorkspaceFilesWithDirs(
  ctx: DemoIdeTreeContext,
  scopeId: WorkspaceScopeId,
  relDir: string | null | undefined,
  maxEntries: number,
): QueryResponse {
  const prefix = relDir ? `${relDir.replace(/\/+$/, '')}/` : ''
  const seen = new Map<string, WorkspaceFileEntry>()

  for (const f of ctx.workspaceFiles) {
    if (!f.rel_path.startsWith(prefix)) continue
    const rest = f.rel_path.slice(prefix.length)
    if (!rest) continue
    const slashIdx = rest.indexOf('/')
    if (slashIdx !== -1) {
      const dirName = rest.slice(0, slashIdx)
      const dirPath = prefix + dirName
      if (!seen.has(dirPath)) {
        seen.set(dirPath, { rel_path: dirPath, name: dirName, is_dir: true, size_bytes: null, git_status: null })
      }
    } else {
      seen.set(f.rel_path, {
        rel_path: f.rel_path,
        name: rest,
        is_dir: false,
        size_bytes: utf8Encoder.encode(f.content_utf8).byteLength,
        git_status: f.git_status,
      })
    }
  }

  for (const dir of ctx.state.extraDirs) {
    if (!dir.startsWith(prefix)) continue
    const rest = dir.slice(prefix.length)
    if (!rest) continue
    const slashIdx = rest.indexOf('/')
    const dirName = slashIdx === -1 ? rest : rest.slice(0, slashIdx)
    const dirPath = prefix + dirName
    if (!seen.has(dirPath)) {
      seen.set(dirPath, { rel_path: dirPath, name: dirName, is_dir: true, size_bytes: null, git_status: null })
    }
  }

  const entries = [...seen.values()]
    .sort((a, b) => (a.is_dir !== b.is_dir ? (a.is_dir ? -1 : 1) : a.name.localeCompare(b.name)))
    .slice(0, maxEntries)

  return { op: 'workspace_files', scope_id: scopeId, entries }
}

export function handleDemoIdeTreeQuery(ctx: DemoIdeTreeContext, req: QueryRequest): QueryResponse | null {
  switch (req.op) {
    case 'list_workspace_files':
      return listDemoWorkspaceFilesWithDirs(ctx, req.scope_id, req.rel_dir, req.max_entries ?? 500)

    case 'inspect_workspace_entry_for_trash': {
      const relPath = normalizeRelPath(req.rel_path)
      const exactFile = ctx.workspaceFiles.find((f) => f.rel_path === relPath)
      if (exactFile) {
        return {
          op: 'workspace_entry_trash_info',
          scope_id: req.scope_id,
          info: {
            rel_path: relPath,
            is_dir: false,
            is_symlink: false,
            descendant_count: 0,
            count_capped: false,
          },
        }
      }
      const dirPrefix = `${relPath}/`
      const matchingFiles = ctx.workspaceFiles.filter((f) => f.rel_path.startsWith(dirPrefix))
      const matchingDirs = [...ctx.state.extraDirs].filter((d) => d.startsWith(dirPrefix))
      const existsDir = ctx.state.extraDirs.has(relPath) || matchingFiles.length > 0
      if (!existsDir) fail('not_found', `Workspace entry not found: ${relPath}`)
      const rawCount = matchingFiles.length + matchingDirs.length
      return {
        op: 'workspace_entry_trash_info',
        scope_id: req.scope_id,
        info: {
          rel_path: relPath,
          is_dir: true,
          is_symlink: false,
          descendant_count: Math.min(rawCount, 1000),
          count_capped: rawCount > 1000,
        },
      }
    }

    case 'get_git_working_status': {
      const isGitScope = req.workspace_scope_id.startsWith('git-')
      const entries: GitStatusEntry[] = isGitScope
        ? ctx.workspaceFiles
            .filter((f) => f.git_status !== null)
            .map((f) => ({
              rel_path: f.rel_path,
              orig_rel_path: null,
              staged: null,
              unstaged: gitStatusKindFromCode(f.git_status),
              untracked: f.git_status === '?',
            }))
        : []
      return {
        op: 'git_working_status',
        status: {
          workspace_scope_id: req.workspace_scope_id,
          branch: isGitScope ? 'main' : null,
          head_oid: isGitScope ? '142993b7b8f8ae22a27b946ab3cbaeb40a27eb47' : null,
          upstream: isGitScope ? 'origin/main' : null,
          ahead: 0,
          behind: 0,
          repo_state: 'clean',
          entries,
          truncated: false,
          observed_at_ms: ctx.nowMs(),
        },
      }
    }

    case 'get_git_working_diff': {
      const relPath = normalizeRelPath(req.rel_path)
      const file = ctx.workspaceFiles.find((f) => f.rel_path === relPath)
      const baseline = ctx.state.baselineByPath.get(relPath) ?? (file?.git_status === 'A' ? '' : file?.content_utf8 ?? '')
      const modified = file?.content_utf8 ?? ''
      const { hunks, added, removed } = computeSimpleDiffHunk(baseline, modified)
      const entry: DiffFileEntry = {
        relative_path: relPath,
        added_lines: added,
        removed_lines: removed,
        binary: false,
        hunks,
        current_sha256: file?.sha256 ?? null,
      }
      return {
        op: 'git_working_diff',
        workspace_scope_id: req.workspace_scope_id,
        staged: Boolean(req.staged),
        entry,
        truncated: false,
      }
    }

    default:
      return null
  }
}

export function handleDemoIdeTreeCommand(ctx: DemoIdeTreeContext, req: CommandRequest): CommandResponse | null {
  switch (req.op) {
    case 'create_workspace_entry': {
      const relPath = normalizeRelPath(req.rel_path)
      const existsFile = ctx.workspaceFiles.some((f) => f.rel_path === relPath)
      const existsDir =
        ctx.state.extraDirs.has(relPath) || ctx.workspaceFiles.some((f) => f.rel_path.startsWith(`${relPath}/`))
      if (existsFile || existsDir) {
        fail('conflict', `Workspace entry already exists: ${relPath}`)
      }
      if (req.kind === 'directory') {
        ctx.state.extraDirs.add(relPath)
      } else {
        const sha = sha256HexBytes(utf8Encoder.encode(''))
        ctx.workspaceFiles.push({ rel_path: relPath, content_utf8: '', sha256: sha, git_status: '?' })
      }
      return { op: 'workspace_entry_created', scope_id: req.scope_id, rel_path: relPath, kind: req.kind }
    }

    case 'rename_workspace_entry': {
      const fromPath = normalizeRelPath(req.from_rel_path)
      const toPath = normalizeRelPath(req.to_rel_path)
      if (fromPath === toPath) {
        return { op: 'workspace_entry_renamed', scope_id: req.scope_id, from_rel_path: fromPath, to_rel_path: toPath }
      }
      const targetExists =
        ctx.workspaceFiles.some((f) => f.rel_path === toPath || f.rel_path.startsWith(`${toPath}/`)) ||
        ctx.state.extraDirs.has(toPath)
      if (targetExists) {
        fail('conflict', `Target path already exists: ${toPath}`)
      }
      const exactFile = ctx.workspaceFiles.find((f) => f.rel_path === fromPath)
      if (exactFile) {
        exactFile.rel_path = toPath
        return { op: 'workspace_entry_renamed', scope_id: req.scope_id, from_rel_path: fromPath, to_rel_path: toPath }
      }
      const fromPrefix = `${fromPath}/`
      let movedAny = false
      for (const f of ctx.workspaceFiles) {
        if (f.rel_path.startsWith(fromPrefix)) {
          f.rel_path = `${toPath}/${f.rel_path.slice(fromPrefix.length)}`
          movedAny = true
        }
      }
      const nextDirs = new Set<string>()
      for (const d of ctx.state.extraDirs) {
        if (d === fromPath) {
          nextDirs.add(toPath)
          movedAny = true
        } else if (d.startsWith(fromPrefix)) {
          nextDirs.add(`${toPath}/${d.slice(fromPrefix.length)}`)
          movedAny = true
        } else {
          nextDirs.add(d)
        }
      }
      ctx.state.extraDirs = nextDirs
      if (!movedAny) fail('not_found', `Workspace entry not found: ${fromPath}`)
      return { op: 'workspace_entry_renamed', scope_id: req.scope_id, from_rel_path: fromPath, to_rel_path: toPath }
    }

    default:
      return null
  }
}

export function demoTrashWorkspaceEntry(ctx: DemoIdeTreeContext, args: DesktopFileActionArgs): void {
  const relPath = normalizeRelPath(args.relPath)
  const dirPrefix = `${relPath}/`
  const beforeLen = ctx.workspaceFiles.length
  const remaining = ctx.workspaceFiles.filter((f) => f.rel_path !== relPath && !f.rel_path.startsWith(dirPrefix))
  const removedDirs = [...ctx.state.extraDirs].filter((d) => d === relPath || d.startsWith(dirPrefix))
  if (remaining.length === beforeLen && removedDirs.length === 0) {
    fail('not_found', `Workspace entry not found: ${relPath}`)
  }
  ctx.workspaceFiles.splice(0, ctx.workspaceFiles.length, ...remaining)
  for (const d of removedDirs) ctx.state.extraDirs.delete(d)
}

export function demoStageDroppedImport(
  ctx: DemoIdeTreeContext,
  input: {
    sessionId: SessionId
    scopeId: WorkspaceScopeId
    targetRelDir?: string
    files: Array<{ name: string; contentUtf8: string }>
    skippedProtectedCount?: number
    skippedSymlinkCount?: number
  },
): StageDroppedImportResult {
  const dirPrefix = input.targetRelDir ? `${input.targetRelDir.replace(/^\/+|\/+$/g, '')}/` : ''
  const batchId = ctx.nextId('drop-batch')
  const incomingFiles = input.files.map((f) => ({
    relPath: `${dirPrefix}${f.name.replace(/^\/+/, '')}`,
    contentUtf8: f.contentUtf8,
  }))
  const conflicts: StagedDropConflict[] = []
  for (const item of incomingFiles) {
    const existing = ctx.workspaceFiles.find((f) => f.rel_path === item.relPath)
    if (existing) {
      conflicts.push({
        rel_path: item.relPath,
        expected_sha256: existing.sha256,
        is_dir: false,
      })
    }
  }
  const skippedProtected = input.skippedProtectedCount ?? 0
  const skippedSymlink = input.skippedSymlinkCount ?? 0

  if (conflicts.length === 0) {
    for (const item of incomingFiles) {
      const sha = sha256HexBytes(utf8Encoder.encode(item.contentUtf8))
      ctx.workspaceFiles.push({
        rel_path: item.relPath,
        content_utf8: item.contentUtf8,
        sha256: sha,
        git_status: '?',
      })
    }
    const autoResult: StageDroppedImportResult = {
      batch_id: batchId,
      session_id: input.sessionId,
      scope_id: input.scopeId,
      target_rel_dir: input.targetRelDir ?? '',
      auto_committed: true,
      imported_count: incomingFiles.length,
      conflicts: [],
      skipped_protected_count: skippedProtected,
      skipped_symlink_count: skippedSymlink,
      expires_at_ms: ctx.nowMs() + 120_000,
    }
    for (const h of ctx.state.dropStagedHandlers) h(autoResult)
    return autoResult
  }

  ctx.state.stagedDrops.set(batchId, {
    batchId,
    sessionId: input.sessionId,
    scopeId: input.scopeId,
    targetRelDir: input.targetRelDir ?? '',
    incomingFiles,
    conflicts,
    skippedProtectedCount: skippedProtected,
    skippedSymlinkCount: skippedSymlink,
  })

  const stagedResult: StageDroppedImportResult = {
    batch_id: batchId,
    session_id: input.sessionId,
    scope_id: input.scopeId,
    target_rel_dir: input.targetRelDir ?? '',
    auto_committed: false,
    imported_count: 0,
    conflicts,
    skipped_protected_count: skippedProtected,
    skipped_symlink_count: skippedSymlink,
    expires_at_ms: ctx.nowMs() + 120_000,
  }
  for (const h of ctx.state.dropStagedHandlers) h(stagedResult)
  return stagedResult
}

export function demoCommitDroppedImport(
  ctx: DemoIdeTreeContext,
  req: CommitDroppedImportRequest,
): CommitDroppedImportResult {
  const batch = ctx.state.stagedDrops.get(req.batch_id)
  if (!batch || batch.sessionId !== req.session_id || batch.scopeId !== req.scope_id) {
    fail('not_found', `Staged import batch not found: ${req.batch_id}`)
  }
  ctx.state.stagedDrops.delete(req.batch_id)

  const overrideMap = new Map((req.overrides ?? []).map((o) => [o.rel_path, o]))
  const existingPaths = new Set(ctx.workspaceFiles.map((f) => f.rel_path))
  let importedCount = 0
  const conflictAbortedPaths: string[] = []

  for (const item of batch.incomingFiles) {
    const existing = ctx.workspaceFiles.find((f) => f.rel_path === item.relPath)
    if (!existing) {
      const sha = sha256HexBytes(utf8Encoder.encode(item.contentUtf8))
      ctx.workspaceFiles.push({
        rel_path: item.relPath,
        content_utf8: item.contentUtf8,
        sha256: sha,
        git_status: '?',
      })
      existingPaths.add(item.relPath)
      importedCount += 1
      continue
    }

    const decision = overrideMap.get(item.relPath)
    const resolution = decision?.resolution ?? req.default_action ?? 'skip'
    if (resolution === 'skip') continue

    if (resolution === 'keep_both') {
      const renamed = makeKeepBothPath(item.relPath, existingPaths)
      const sha = sha256HexBytes(utf8Encoder.encode(item.contentUtf8))
      ctx.workspaceFiles.push({
        rel_path: renamed,
        content_utf8: item.contentUtf8,
        sha256: sha,
        git_status: '?',
      })
      existingPaths.add(renamed)
      importedCount += 1
      continue
    }

    // Overwrite strictly verifies Stage 1 expected_sha256 CAS (INV-V38-DROP-02).
    // Supports both per-path override sha and compact default_action='overwrite' backed by Stage 1 batch lock.
    const stage1LockedSha =
      batch.conflicts.find((c) => c.rel_path === item.relPath)?.expected_sha256 ?? null
    const expectedSha = decision?.expected_sha256 ?? (req.default_action === 'overwrite' ? stage1LockedSha : null)
    if (!expectedSha || expectedSha !== existing.sha256) {
      conflictAbortedPaths.push(item.relPath)
      continue
    }
    const sha = sha256HexBytes(utf8Encoder.encode(item.contentUtf8))
    existing.content_utf8 = item.contentUtf8
    existing.sha256 = sha
    existing.git_status = 'M'
    importedCount += 1
  }

  return {
    batch_id: req.batch_id,
    imported_count: importedCount,
    skipped_protected_count: batch.skippedProtectedCount,
    skipped_symlink_count: batch.skippedSymlinkCount,
    conflict_aborted_paths: conflictAbortedPaths,
  }
}

export function emitDemoNativeDragHover(state: DemoIdeTreeState, ev: NativeDragHoverEvent): void {
  for (const h of state.hoverHandlers) h(ev)
}
