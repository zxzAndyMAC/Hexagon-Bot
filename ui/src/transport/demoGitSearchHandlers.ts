// Offline DemoTransport handlers for V38-UI-GIT-SEARCH (P1-1 Working-Tree Git + P1-2 QuickOpen / Code Search / Diagnostics).
// Strictly scope-bucketed per WorkspaceScopeId so switching worktrees never mixes Git or diagnostics state.
import {
  MAX_CODE_SEARCH_LINE_CHARS,
  MAX_CODE_SEARCH_MATCHES,
  MAX_GIT_BRANCH_LIST_LIMIT,
  MAX_GIT_COMMIT_LOG_LIMIT,
  MAX_QUICK_OPEN_LIMIT,
  type CanonicalSessionSnapshot,
  type CommandRequest,
  type CommandResponse,
  type DiffFileEntry,
  type DiffHunk,
  type GitBranchEntry,
  type GitCommitEntry,
  type GitFileStatusKind,
  type GitRepoState,
  type GitStashEntry,
  type GitStatusEntry,
  type GitWorkingStatus,
  type QueryRequest,
  type QueryResponse,
  type SafeU64,
  type SessionId,
  type StreamPayload,
  type StreamTopic,
  type TextHighlightRange,
  type WorkspaceCodeMatch,
  type WorkspaceDiagnosticEntry,
  type WorkspaceDiagnosticsSnapshot,
  type WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import { validateSafeFindRegex } from '@/components/views/ide/regexSafety'
import { ProtocolErrorException } from './client'
import { sha256HexBytes } from './demoAdeP0Handlers'
import type { DemoWorkspaceFileRecord } from './demoIdeTreeHandlers'

interface StoredStashSnapshot {
  entry: GitStashEntry
  workingCopyByPath: Map<string, string>
  stagedByPath: Map<string, string | null>
}

export interface DemoGitScopeState {
  branch: string | null
  headOid: string | null
  upstream: string | null
  ahead: number
  behind: number
  repoState: GitRepoState
  stagedByPath: Map<string, string | null>
  branches: GitBranchEntry[]
  commits: GitCommitEntry[]
  stashes: StoredStashSnapshot[]
  diagnostics: WorkspaceDiagnosticsSnapshot
}

export interface DemoGitSearchState {
  byScope: Map<WorkspaceScopeId, DemoGitScopeState>
  commitCounter: number
}

export interface DemoGitSearchContext {
  state: DemoGitSearchState
  workspaceFiles: DemoWorkspaceFileRecord[]
  baselineByPath: Map<string, string>
  sessions: Map<SessionId, CanonicalSessionSnapshot>
  isGitScope: (scopeId: WorkspaceScopeId) => boolean
  nowMs: () => SafeU64
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => void
}

const utf8Encoder = new TextEncoder()

function fail(
  code: 'validation_failed' | 'conflict' | 'not_found' | 'unauthorized',
  message: string,
  details?: string,
): never {
  throw new ProtocolErrorException({
    code,
    message,
    details,
    retryable: code === 'conflict',
    recovery_action: { kind: 'none' },
  })
}

function isValidBranchName(name: string): boolean {
  const trimmed = name.trim()
  if (!trimmed || trimmed.length > 128) return false
  if (trimmed.startsWith('-') || trimmed.startsWith('/') || trimmed.endsWith('/') || trimmed.endsWith('.')) return false
  if (trimmed.includes('..') || trimmed.includes('@{') || trimmed.includes('\\')) return false
  if (/[\s~^:?*[\]]/.test(trimmed)) return false
  for (let i = 0; i < trimmed.length; i += 1) {
    const code = trimmed.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return false
  }
  return true
}

function makeDefaultDiagnostics(scopeId: WorkspaceScopeId, nowMs: SafeU64): WorkspaceDiagnosticsSnapshot {
  const diagnostics: WorkspaceDiagnosticEntry[] = [
    {
      rel_path: 'src/components/AppShell.tsx',
      line: 2,
      column: 10,
      end_line: 2,
      end_column: 24,
      severity: 'warning',
      toolchain: 'js_ts_fast',
      code: 'no-unused-vars',
      message: 'Unused helper reference in demo preview file',
    },
    {
      rel_path: 'src/transport/client.ts',
      line: 1,
      column: 1,
      end_line: 1,
      end_column: 18,
      severity: 'error',
      toolchain: 'type_script',
      code: 'TS2304',
      message: 'Cannot find name `demoConfig` in this scope',
    },
  ]
  return {
    workspace_scope_id: scopeId,
    revision: 1,
    diagnostics,
    error_count: diagnostics.filter((d) => d.severity === 'error').length,
    warning_count: diagnostics.filter((d) => d.severity === 'warning').length,
    truncated: false,
    root_cause_summary: '1 TypeScript unresolved identifier (`demoConfig`) in `src/transport/client.ts` and 1 lint warning in `src/components/AppShell.tsx`.',
    updated_at_ms: nowMs,
  }
}

export function createDemoGitSearchState(): DemoGitSearchState {
  return {
    byScope: new Map(),
    commitCounter: 1,
  }
}

export function ensureDemoGitScopeState(
  ctx: DemoGitSearchContext,
  scopeId: WorkspaceScopeId,
): DemoGitScopeState {
  let scopeState = ctx.state.byScope.get(scopeId)
  if (scopeState) return scopeState

  const isGit = ctx.isGitScope(scopeId)
  const now = ctx.nowMs()
  const baseOid = '142993b7b8f8ae22a27b946ab3cbaeb40a27eb47'
  scopeState = {
    branch: isGit ? 'main' : null,
    headOid: isGit ? baseOid : null,
    upstream: isGit ? 'origin/main' : null,
    ahead: isGit ? 1 : 0,
    behind: 0,
    repoState: 'clean',
    stagedByPath: new Map(),
    branches: isGit
      ? [
          {
            name: 'main',
            is_current: true,
            is_remote: false,
            head_oid: baseOid,
            upstream: 'origin/main',
            ahead: 1,
            behind: 0,
            worktree_label: 'hexagon-app',
          },
          {
            name: 'feat/ide-search',
            is_current: false,
            is_remote: false,
            head_oid: '9a7c2e14f6c0a214b8d10e9a1f2b3c4d5e6f7a8b',
            upstream: null,
            ahead: 0,
            behind: 0,
            worktree_label: null,
          },
          {
            name: 'fix/hunk-cas',
            is_current: false,
            is_remote: false,
            head_oid: '4f8d12aa91e0b77c23d45f67890abcde12345678',
            upstream: 'origin/fix/hunk-cas',
            ahead: 0,
            behind: 2,
            worktree_label: null,
          },
        ]
      : [],
    commits: isGit
      ? [
          {
            oid: baseOid,
            short_oid: baseOid.slice(0, 7),
            subject: 'feat(ide): add virtualized editor surface and large-file guard',
            author_name: 'Hexagon Demo',
            committed_at_ms: now - 3_600_000,
            parent_oids: ['9a7c2e14f6c0a214b8d10e9a1f2b3c4d5e6f7a8b'],
          },
          {
            oid: '9a7c2e14f6c0a214b8d10e9a1f2b3c4d5e6f7a8b',
            short_oid: '9a7c2e1',
            subject: 'feat(protocol): add v3.8 git working tree and search bindings',
            author_name: 'Hexagon Demo',
            committed_at_ms: now - 7_200_000,
            parent_oids: ['4f8d12aa91e0b77c23d45f67890abcde12345678'],
          },
          {
            oid: '4f8d12aa91e0b77c23d45f67890abcde12345678',
            short_oid: '4f8d12a',
            subject: 'chore(workspace): verify 8-crate DAG and token contrast gates',
            author_name: 'Hexagon Demo',
            committed_at_ms: now - 86_400_000,
            parent_oids: [],
          },
        ]
      : [],
    stashes: [],
    diagnostics: makeDefaultDiagnostics(scopeId, now),
  }
  ctx.state.byScope.set(scopeId, scopeState)
  return scopeState
}

function computeSimpleDiffHunk(original: string, modified: string): { hunks: DiffHunk[]; added: number; removed: number } {
  if (original === modified) return { hunks: [], added: 0, removed: 0 }
  const origLines = original === '' ? [] : original.split('\n')
  const modLines = modified === '' ? [] : modified.split('\n')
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

function computeStatusEntries(ctx: DemoGitSearchContext, scopeState: DemoGitScopeState): GitStatusEntry[] {
  const paths = new Set<string>()
  for (const f of ctx.workspaceFiles) paths.add(f.rel_path)
  for (const p of scopeState.stagedByPath.keys()) paths.add(p)

  const entries: GitStatusEntry[] = []
  for (const relPath of [...paths].sort()) {
    const file = ctx.workspaceFiles.find((f) => f.rel_path === relPath)
    const hasHead = ctx.baselineByPath.has(relPath)
    const headContent = ctx.baselineByPath.get(relPath) ?? null
    const hasStagedOverride = scopeState.stagedByPath.has(relPath)
    const indexContent = hasStagedOverride ? (scopeState.stagedByPath.get(relPath) ?? null) : headContent
    const workContent = file ? file.content_utf8 : null

    let staged: GitFileStatusKind | null = null
    if (hasStagedOverride) {
      if (headContent === null && indexContent !== null) staged = 'added'
      else if (headContent !== null && indexContent === null) staged = 'deleted'
      else if (headContent !== indexContent) staged = 'modified'
    }

    let unstaged: GitFileStatusKind | null = null
    let untracked = false
    if (indexContent === null && workContent !== null) {
      if (file?.git_status === '?') {
        untracked = true
        unstaged = 'untracked'
      } else if (!hasHead && !hasStagedOverride) {
        untracked = true
        unstaged = 'untracked'
      }
    } else if (indexContent !== null && workContent === null) {
      unstaged = 'deleted'
    } else if (indexContent !== workContent) {
      unstaged = 'modified'
    } else if (!hasStagedOverride && file?.git_status) {
      const fallbackKind = gitStatusKindFromCode(file.git_status)
      if (fallbackKind === 'untracked') {
        untracked = true
        unstaged = 'untracked'
      } else if (fallbackKind) {
        unstaged = fallbackKind
      }
    }

    if (staged || unstaged || untracked) {
      entries.push({
        rel_path: relPath,
        orig_rel_path: null,
        staged,
        unstaged,
        untracked,
      })
    }
  }
  return entries
}

function buildWorkingStatus(ctx: DemoGitSearchContext, scopeId: WorkspaceScopeId): GitWorkingStatus {
  const isGit = ctx.isGitScope(scopeId)
  const scopeState = ensureDemoGitScopeState(ctx, scopeId)
  const entries = isGit ? computeStatusEntries(ctx, scopeState) : []
  return {
    workspace_scope_id: scopeId,
    branch: isGit ? scopeState.branch : null,
    head_oid: isGit ? scopeState.headOid : null,
    upstream: isGit ? scopeState.upstream : null,
    ahead: isGit ? scopeState.ahead : 0,
    behind: isGit ? scopeState.behind : 0,
    repo_state: isGit ? scopeState.repoState : 'clean',
    entries,
    truncated: false,
    observed_at_ms: ctx.nowMs(),
  }
}

function globToRegExp(glob: string): RegExp {
  const escaped = glob
    .trim()
    .replace(/[.+^${}()|[\]\\]/g, '\\$&')
    .replace(/\*\*/g, '::DOUBLE_STAR::')
    .replace(/\*/g, '[^/]*')
    .replace(/\?/g, '[^/]')
    .replace(/::DOUBLE_STAR::/g, '.*')
  return new RegExp(`^${escaped}$`, 'i')
}

function matchesGlobFilter(relPath: string, rawGlob: string | null | undefined): boolean {
  if (!rawGlob || !rawGlob.trim()) return true
  const parts = rawGlob
    .split(',')
    .map((p) => p.trim())
    .filter(Boolean)
  if (parts.length === 0) return true
  return parts.some((g) => {
    const pattern = g.includes('/') || g.startsWith('*') ? g : `**/${g}`
    return globToRegExp(pattern).test(relPath)
  })
}

function fuzzyMatchPath(
  relPath: string,
  query: string,
): { score: number; ranges: TextHighlightRange[] } | null {
  const q = query.trim().toLowerCase()
  if (!q) return { score: 0, ranges: [] }
  const lower = relPath.toLowerCase()
  const baseStart = relPath.lastIndexOf('/') + 1
  const positions: number[] = []
  let qi = 0
  let score = 0
  let prevIdx = -2

  for (let i = 0; i < lower.length && qi < q.length; i += 1) {
    if (lower[i] === q[qi]) {
      positions.push(i)
      score += 10
      if (i === prevIdx + 1) score += 8
      if (i === 0 || relPath[i - 1] === '/' || relPath[i - 1] === '-' || relPath[i - 1] === '_' || relPath[i - 1] === '.') {
        score += 12
      }
      if (i >= baseStart) score += 6
      prevIdx = i
      qi += 1
    }
  }
  if (qi !== q.length) return null

  const ranges: TextHighlightRange[] = []
  for (const pos of positions) {
    const prev = ranges[ranges.length - 1]
    if (prev && prev.end_utf16 === pos) {
      prev.end_utf16 = pos + 1
    } else {
      ranges.push({ start_utf16: pos, end_utf16: pos + 1 })
    }
  }
  return { score, ranges }
}

function applyHunkPatchText(baseText: string, hunkPatch: string, reverse: boolean): string {
  const baseLines = baseText === '' ? [] : baseText.split('\n')
  const patchLines = hunkPatch.split('\n')
  const headerLine = patchLines.find((l) => l.startsWith('@@'))
  if (!headerLine) return baseText
  const m = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(headerLine)
  if (!m) return baseText
  const startLine = Math.max(1, Number(reverse ? m[3] : m[1]))
  const expectedOld: string[] = []
  const replacement: string[] = []
  for (const line of patchLines) {
    if (line.startsWith('@@') || line.startsWith('---') || line.startsWith('+++')) continue
    if (line.startsWith('+')) {
      if (reverse) expectedOld.push(line.slice(1))
      else replacement.push(line.slice(1))
    } else if (line.startsWith('-')) {
      if (reverse) replacement.push(line.slice(1))
      else expectedOld.push(line.slice(1))
    } else if (line.startsWith(' ')) {
      expectedOld.push(line.slice(1))
      replacement.push(line.slice(1))
    }
  }
  const idx = Math.min(baseLines.length, startLine - 1)
  const next = [...baseLines.slice(0, idx), ...replacement, ...baseLines.slice(idx + expectedOld.length)]
  return next.join('\n')
}

export function handleDemoGitSearchQuery(
  ctx: DemoGitSearchContext,
  req: QueryRequest,
): QueryResponse | null {
  switch (req.op) {
    case 'get_git_working_status':
      return {
        op: 'git_working_status',
        status: buildWorkingStatus(ctx, req.workspace_scope_id),
      }

    case 'get_git_working_diff': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const relPath = req.rel_path.trim().replace(/^\/+|\/+$/g, '')
      const file = ctx.workspaceFiles.find((f) => f.rel_path === relPath)
      const headContent = ctx.baselineByPath.get(relPath) ?? (file?.git_status === 'A' ? '' : file?.content_utf8 ?? '')
      const hasStaged = scopeState.stagedByPath.has(relPath)
      const indexContent = hasStaged ? (scopeState.stagedByPath.get(relPath) ?? '') : headContent
      const workContent = file?.content_utf8 ?? ''
      const fromText = req.staged ? headContent : indexContent
      const toText = req.staged ? indexContent : workContent
      const { hunks, added, removed } = computeSimpleDiffHunk(fromText, toText)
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

    case 'list_git_branches': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const limit = Math.min(req.limit ?? MAX_GIT_BRANCH_LIST_LIMIT, MAX_GIT_BRANCH_LIST_LIMIT)
      return {
        op: 'git_branch_list',
        workspace_scope_id: req.workspace_scope_id,
        branches: scopeState.branches.slice(0, limit).map((b) => ({ ...b })),
        truncated: scopeState.branches.length > limit,
      }
    }

    case 'get_git_commit_log': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const limit = Math.min(req.limit ?? 20, MAX_GIT_COMMIT_LOG_LIMIT)
      const startIdx = req.cursor ? Number.parseInt(req.cursor, 10) || 0 : 0
      const slice = scopeState.commits.slice(startIdx, startIdx + limit).map((c) => ({ ...c }))
      const nextIdx = startIdx + slice.length
      const hasMore = nextIdx < scopeState.commits.length
      return {
        op: 'git_commit_log',
        workspace_scope_id: req.workspace_scope_id,
        commits: slice,
        next_cursor: hasMore ? String(nextIdx) : null,
        has_more: hasMore,
      }
    }

    case 'list_git_stashes': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      return {
        op: 'git_stash_list',
        workspace_scope_id: req.workspace_scope_id,
        stashes: scopeState.stashes.map((s, idx) => ({
          ...s.entry,
          index: idx,
          stash_ref: `stash@{${idx}}`,
        })),
      }
    }

    case 'quick_open_files': {
      const limit = Math.min(req.limit ?? 40, MAX_QUICK_OPEN_LIMIT)
      const query = req.query ?? ''
      const hits = ctx.workspaceFiles
        .map((f) => {
          const matched = fuzzyMatchPath(f.rel_path, query)
          if (!matched) return null
          const inActiveTurn = Boolean(f.git_status === 'M' || f.git_status === 'A')
          return {
            rel_path: f.rel_path,
            score: matched.score + (inActiveTurn ? 5 : 0),
            highlight_ranges: matched.ranges,
            in_active_turn: inActiveTurn,
          }
        })
        .filter((item): item is NonNullable<typeof item> => item !== null)
        .sort((a, b) => {
          if (b.score !== a.score) return b.score - a.score
          const aBase = a.rel_path.slice(a.rel_path.lastIndexOf('/') + 1).length
          const bBase = b.rel_path.slice(b.rel_path.lastIndexOf('/') + 1).length
          if (aBase !== bBase) return aBase - bBase
          return a.rel_path.localeCompare(b.rel_path)
        })
        .slice(0, limit)
      return {
        op: 'quick_open_file_list',
        workspace_scope_id: req.workspace_scope_id,
        hits,
        indexed_files: ctx.workspaceFiles.length,
        elapsed_ms: 4,
      }
    }

    case 'search_workspace_code': {
      const q = req.query ?? ''
      if (!q.trim()) {
        return {
          op: 'workspace_code_search_results',
          workspace_scope_id: req.workspace_scope_id,
          matches: [],
          truncated: false,
          elapsed_ms: 1,
        }
      }
      const isRegex = Boolean(req.is_regex)
      const caseSensitive = Boolean(req.case_sensitive)
      const maxMatches = Math.min(req.max_matches ?? MAX_CODE_SEARCH_MATCHES, MAX_CODE_SEARCH_MATCHES)
      let regex: RegExp | null = null
      if (isRegex) {
        const safe = validateSafeFindRegex(q)
        if (!safe.ok) {
          fail('validation_failed', `Rejected unsafe or invalid search regex (${safe.reason})`)
        }
        regex = new RegExp(q, caseSensitive ? 'g' : 'gi')
      }

      const matches: WorkspaceCodeMatch[] = []
      let truncated = false
      const needle = caseSensitive ? q : q.toLowerCase()

      for (const file of ctx.workspaceFiles) {
        if (!matchesGlobFilter(file.rel_path, req.include_glob)) continue
        if (req.exclude_glob && req.exclude_glob.trim() && matchesGlobFilter(file.rel_path, req.exclude_glob)) {
          continue
        }
        const lines = file.content_utf8.split('\n')
        for (let lineIdx = 0; lineIdx < lines.length; lineIdx += 1) {
          const rawLine = lines[lineIdx] ?? ''
          const lineText = rawLine.slice(0, MAX_CODE_SEARCH_LINE_CHARS)
          const ranges: TextHighlightRange[] = []

          if (regex) {
            regex.lastIndex = 0
            let m: RegExpExecArray | null
            while ((m = regex.exec(lineText)) !== null) {
              if (m[0].length === 0) {
                regex.lastIndex += 1
                continue
              }
              ranges.push({ start_utf16: m.index, end_utf16: m.index + m[0].length })
              if (ranges.length >= 16) break
            }
          } else {
            const haystack = caseSensitive ? lineText : lineText.toLowerCase()
            let pos = haystack.indexOf(needle)
            while (pos !== -1) {
              ranges.push({ start_utf16: pos, end_utf16: pos + needle.length })
              if (ranges.length >= 16) break
              pos = haystack.indexOf(needle, pos + Math.max(1, needle.length))
            }
          }

          if (ranges.length > 0) {
            if (matches.length >= maxMatches) {
              truncated = true
              break
            }
            matches.push({
              rel_path: file.rel_path,
              line_number: lineIdx + 1,
              // Protocol invariant (hex-protocol/src/tests.rs & v38_ide_git.rs): column_utf16 is 0-based.
              column_utf16: ranges[0].start_utf16,
              line_text: lineText,
              highlight_ranges: ranges,
            })
          }
        }
        if (truncated) break
      }

      return {
        op: 'workspace_code_search_results',
        workspace_scope_id: req.workspace_scope_id,
        matches,
        truncated,
        elapsed_ms: 7,
      }
    }

    case 'get_workspace_diagnostics': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      return {
        op: 'workspace_diagnostics',
        snapshot: {
          ...scopeState.diagnostics,
          diagnostics: [...(scopeState.diagnostics.diagnostics ?? [])],
        },
      }
    }

    default:
      return null
  }
}

export function handleDemoGitSearchCommand(
  ctx: DemoGitSearchContext,
  req: CommandRequest,
): CommandResponse | null {
  switch (req.op) {
    case 'stage_git_paths': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const affected: string[] = []
      for (const relPath of req.rel_paths) {
        const file = ctx.workspaceFiles.find((f) => f.rel_path === relPath)
        if (file) {
          scopeState.stagedByPath.set(relPath, file.content_utf8)
          affected.push(relPath)
        } else if (ctx.baselineByPath.has(relPath)) {
          scopeState.stagedByPath.set(relPath, null)
          affected.push(relPath)
        }
      }
      return {
        op: 'git_paths_staged',
        workspace_scope_id: req.workspace_scope_id,
        affected_paths: affected,
      }
    }

    case 'unstage_git_paths': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const affected: string[] = []
      for (const relPath of req.rel_paths) {
        if (scopeState.stagedByPath.delete(relPath)) {
          affected.push(relPath)
        }
      }
      return {
        op: 'git_paths_unstaged',
        workspace_scope_id: req.workspace_scope_id,
        affected_paths: affected,
      }
    }

    case 'apply_git_hunk_index': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const file = ctx.workspaceFiles.find((f) => f.rel_path === req.rel_path)
      if (!file) fail('not_found', `Workspace file not found: ${req.rel_path}`)
      if (file.sha256 !== req.expected_file_sha256) {
        fail('conflict', 'File changed on disk; CAS SHA-256 mismatch prevented hunk index update')
      }
      const headContent = ctx.baselineByPath.get(req.rel_path) ?? ''
      const curIndex = scopeState.stagedByPath.has(req.rel_path)
        ? (scopeState.stagedByPath.get(req.rel_path) ?? '')
        : headContent
      const nextIndex = applyHunkPatchText(curIndex, req.hunk_patch, Boolean(req.reverse))
      if (nextIndex === headContent) {
        scopeState.stagedByPath.delete(req.rel_path)
      } else {
        scopeState.stagedByPath.set(req.rel_path, nextIndex)
      }
      return {
        op: 'git_hunk_index_applied',
        workspace_scope_id: req.workspace_scope_id,
        rel_path: req.rel_path,
        reverse: Boolean(req.reverse),
        new_file_sha256: file.sha256,
      }
    }

    case 'discard_git_working_paths': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const discarded: string[] = []
      for (const relPath of req.rel_paths) {
        const idx = ctx.workspaceFiles.findIndex((f) => f.rel_path === relPath)
        const headContent = ctx.baselineByPath.get(relPath)
        const indexContent = scopeState.stagedByPath.has(relPath)
          ? scopeState.stagedByPath.get(relPath)
          : headContent
        if (indexContent !== undefined && indexContent !== null) {
          const sha = sha256HexBytes(utf8Encoder.encode(indexContent))
          if (idx !== -1) {
            ctx.workspaceFiles[idx].content_utf8 = indexContent
            ctx.workspaceFiles[idx].sha256 = sha
            ctx.workspaceFiles[idx].git_status = null
          } else {
            ctx.workspaceFiles.push({ rel_path: relPath, content_utf8: indexContent, sha256: sha, git_status: null })
          }
          discarded.push(relPath)
        } else if (req.include_untracked && idx !== -1) {
          ctx.workspaceFiles.splice(idx, 1)
          discarded.push(relPath)
        }
      }
      return {
        op: 'git_working_paths_discarded',
        workspace_scope_id: req.workspace_scope_id,
        discarded_paths: discarded,
      }
    }

    case 'create_git_commit': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const msg = req.message.trim()
      if (!msg) fail('validation_failed', 'Commit message cannot be empty')
      if (scopeState.stagedByPath.size === 0 && !req.amend) {
        fail('validation_failed', 'No staged changes to commit')
      }
      for (const [relPath, content] of scopeState.stagedByPath.entries()) {
        if (content === null) {
          ctx.baselineByPath.delete(relPath)
        } else {
          ctx.baselineByPath.set(relPath, content)
          const f = ctx.workspaceFiles.find((item) => item.rel_path === relPath)
          if (f && f.content_utf8 === content) f.git_status = null
        }
      }
      scopeState.stagedByPath.clear()
      ctx.state.commitCounter += 1
      const oid = sha256HexBytes(utf8Encoder.encode(`${msg}:${ctx.state.commitCounter}:${ctx.nowMs()}`)).slice(0, 40)
      const commit: GitCommitEntry = {
        oid,
        short_oid: oid.slice(0, 7),
        subject: msg.split('\n')[0] ?? msg,
        author_name: 'Hexagon Demo',
        committed_at_ms: ctx.nowMs(),
        parent_oids: scopeState.headOid ? [scopeState.headOid] : [],
      }
      if (req.amend && scopeState.commits.length > 0) {
        scopeState.commits[0] = commit
      } else {
        scopeState.commits.unshift(commit)
        scopeState.ahead += 1
      }
      scopeState.headOid = oid
      for (const b of scopeState.branches) {
        if (b.is_current) {
          b.head_oid = oid
          b.ahead = scopeState.ahead
        }
      }
      return {
        op: 'git_commit_created',
        workspace_scope_id: req.workspace_scope_id,
        commit,
      }
    }

    case 'run_git_stash_op': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const op = req.stash_op
      if (op.kind === 'push') {
        const workingCopyByPath = new Map<string, string>()
        const stashedUntrackedPaths = new Set<string>()
        for (const f of ctx.workspaceFiles) {
          const baseline = ctx.baselineByPath.get(f.rel_path)
          if (baseline === undefined && !op.include_untracked) continue
          if (baseline !== f.content_utf8 || f.git_status) {
            workingCopyByPath.set(f.rel_path, f.content_utf8)
            if (baseline !== undefined) {
              f.content_utf8 = baseline
              f.sha256 = sha256HexBytes(utf8Encoder.encode(baseline))
              f.git_status = null
            } else if (op.include_untracked) {
              stashedUntrackedPaths.add(f.rel_path)
            }
          }
        }
        if (stashedUntrackedPaths.size > 0) {
          for (let i = ctx.workspaceFiles.length - 1; i >= 0; i -= 1) {
            if (stashedUntrackedPaths.has(ctx.workspaceFiles[i].rel_path)) {
              ctx.workspaceFiles.splice(i, 1)
            }
          }
        }
        const entry: GitStashEntry = {
          index: 0,
          stash_ref: 'stash@{0}',
          message: op.message?.trim() || `WIP on ${scopeState.branch ?? 'HEAD'}`,
          branch: scopeState.branch,
          created_at_ms: ctx.nowMs(),
        }
        scopeState.stashes.unshift({
          entry,
          workingCopyByPath,
          stagedByPath: new Map(scopeState.stagedByPath),
        })
        scopeState.stagedByPath.clear()
        return {
          op: 'git_stash_op_completed',
          workspace_scope_id: req.workspace_scope_id,
          stash_ref: 'stash@{0}',
          remaining_count: scopeState.stashes.length,
        }
      }
      const target = scopeState.stashes[op.index]
      if (!target) fail('not_found', `Stash index ${op.index} not found`)
      if (op.kind === 'pop' || op.kind === 'apply') {
        for (const [relPath, content] of target.workingCopyByPath.entries()) {
          const sha = sha256HexBytes(utf8Encoder.encode(content))
          const existing = ctx.workspaceFiles.find((f) => f.rel_path === relPath)
          if (existing) {
            existing.content_utf8 = content
            existing.sha256 = sha
            existing.git_status = 'M'
          } else {
            ctx.workspaceFiles.push({ rel_path: relPath, content_utf8: content, sha256: sha, git_status: '?' })
          }
        }
        for (const [k, v] of target.stagedByPath.entries()) {
          scopeState.stagedByPath.set(k, v)
        }
        if (op.kind === 'pop') scopeState.stashes.splice(op.index, 1)
      } else if (op.kind === 'drop') {
        scopeState.stashes.splice(op.index, 1)
      }
      return {
        op: 'git_stash_op_completed',
        workspace_scope_id: req.workspace_scope_id,
        stash_ref: target.entry.stash_ref,
        remaining_count: scopeState.stashes.length,
      }
    }

    case 'run_git_sync_op': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const op = req.sync_op
      let summary = 'Fetched latest remote refs'
      if (op.kind === 'pull') {
        scopeState.behind = 0
        summary = op.rebase ? 'Rebased onto upstream' : 'Pulled latest commits from upstream'
      } else if (op.kind === 'push') {
        scopeState.ahead = 0
        if (op.set_upstream && scopeState.branch) {
          scopeState.upstream = `origin/${scopeState.branch}`
        }
        summary = `Pushed ${scopeState.branch ?? 'HEAD'} to ${scopeState.upstream ?? 'origin'}`
      }
      for (const b of scopeState.branches) {
        if (b.is_current) {
          b.ahead = scopeState.ahead
          b.behind = scopeState.behind
          b.upstream = scopeState.upstream
        }
      }
      return {
        op: 'git_sync_op_completed',
        workspace_scope_id: req.workspace_scope_id,
        sync_op: op,
        summary,
        completed_at_ms: ctx.nowMs(),
      }
    }

    case 'draft_git_commit_intent': {
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const entries = computeStatusEntries(ctx, scopeState)
      const stagedPaths = entries.filter((e) => e.staged != null).map((e) => e.rel_path)
      const paths = stagedPaths.length > 0 ? stagedPaths : entries.map((e) => e.rel_path)
      const firstPath = paths[0] ?? 'workspace'
      return {
        op: 'git_commit_intent_drafted',
        draft: {
          workspace_scope_id: req.workspace_scope_id,
          subject: `feat(ide): update ${firstPath.split('/').pop() ?? 'workspace'}`,
          body: paths.length > 0 ? `Updated ${paths.join(', ')}.` : 'Clean working tree.',
          clusters:
            paths.length > 0
              ? [
                  {
                    label: 'Workspace changes',
                    rel_paths: paths,
                    rationale: 'Grouped related working-tree edits into a focused commit.',
                  },
                ]
              : [],
          diagnostics_passed: (scopeState.diagnostics.error_count ?? 0) === 0,
          generated_at_ms: ctx.nowMs(),
        },
      }
    }

    case 'switch_git_branch': {
      if (!isValidBranchName(req.branch_name)) {
        fail('validation_failed', `Invalid branch name: ${req.branch_name}`)
      }
      const snap = ctx.sessions.get(req.session_id)
      if (snap?.summary.is_running) {
        fail('conflict', 'Cannot switch branch while a task is actively running in this workspace')
      }
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      const targetBranch = scopeState.branches.find((b) => b.name === req.branch_name)
      const dirtyEntries = computeStatusEntries(ctx, scopeState)
      let stashRef: string | null = null

      if (dirtyEntries.length > 0) {
        if (!req.stash_dirty) {
          fail(
            'conflict',
            `Uncommitted changes would be overwritten by switching to ${req.branch_name}; switch aborted safely.`,
          )
        }
        const stashRes = handleDemoGitSearchCommand(ctx, {
          op: 'run_git_stash_op',
          workspace_scope_id: req.workspace_scope_id,
          stash_op: { kind: 'push', message: 'hexagon-auto-stash', include_untracked: true },
        })
        if (stashRes?.op === 'git_stash_op_completed') {
          stashRef = stashRes.stash_ref ?? 'stash@{0}'
        }
        if (req.branch_name.startsWith('fail-after-stash/')) {
          fail(
            'conflict',
            `Branch switch to ${req.branch_name} failed after stashing local changes.`,
            stashRef ?? 'stash@{0}',
          )
        }
      }

      if (!targetBranch) {
        fail('not_found', `Branch not found: ${req.branch_name}`)
      }
      for (const b of scopeState.branches) {
        b.is_current = b.name === targetBranch.name
      }
      scopeState.branch = targetBranch.name
      scopeState.headOid = targetBranch.head_oid ?? scopeState.headOid
      scopeState.upstream = targetBranch.upstream ?? null
      scopeState.ahead = targetBranch.ahead ?? 0
      scopeState.behind = targetBranch.behind ?? 0
      if (snap && snap.summary.workspace.kind === 'git_repo') {
        snap.summary.workspace = { ...snap.summary.workspace, branch: targetBranch.name }
      }
      return {
        op: 'git_branch_switched',
        result: {
          workspace_scope_id: req.workspace_scope_id,
          branch_name: targetBranch.name,
          head_oid: scopeState.headOid,
          stash_ref: stashRef,
        },
      }
    }

    case 'create_git_branch': {
      if (!isValidBranchName(req.branch_name)) {
        fail('validation_failed', `Invalid branch name: ${req.branch_name}`)
      }
      const snap = ctx.sessions.get(req.session_id)
      if (req.checkout !== false && snap?.summary.is_running) {
        fail('conflict', 'Cannot checkout new branch while a task is actively running in this workspace')
      }
      const scopeState = ensureDemoGitScopeState(ctx, req.workspace_scope_id)
      if (scopeState.branches.some((b) => b.name === req.branch_name)) {
        fail('conflict', `Branch already exists: ${req.branch_name}`)
      }
      const checkout = req.checkout !== false
      const created: GitBranchEntry = {
        name: req.branch_name,
        is_current: checkout,
        is_remote: false,
        head_oid: scopeState.headOid,
        upstream: null,
        ahead: 0,
        behind: 0,
        worktree_label: null,
      }
      if (checkout) {
        for (const b of scopeState.branches) b.is_current = false
        scopeState.branch = created.name
        scopeState.upstream = null
        scopeState.ahead = 0
        scopeState.behind = 0
        if (snap && snap.summary.workspace.kind === 'git_repo') {
          snap.summary.workspace = { ...snap.summary.workspace, branch: created.name }
        }
      }
      scopeState.branches.unshift(created)
      return {
        op: 'git_branch_created',
        workspace_scope_id: req.workspace_scope_id,
        branch: { ...created },
        checked_out: checkout,
      }
    }

    default:
      return null
  }
}
