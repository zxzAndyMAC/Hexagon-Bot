// Pure Wave 3.2B-1 DemoTransport seed data, FTS5 search/snippet, chunked Markdown, and policy helpers (<= 310 lines).
import {
  DEFAULT_HISTORY_SEARCH_LIMIT,
  MAX_HISTORY_SEARCH_LIMIT,
  MAX_HISTORY_SEARCH_OFFSET,
  MAX_HISTORY_SEARCH_SNIPPET_CHARS,
  MAX_MEDIA_CHUNK_BYTES,
  type Bot,
  type BotId,
  type CanonicalSessionSnapshot,
  type DiscoveredInstructionFile,
  type GroupTask,
  type GroupTaskComment,
  type GroupTaskId,
  type HexignoreStatus,
  type HistorySearchDocKind,
  type HistorySearchHit,
  type SessionId,
  type SessionPermissionMode,
  type TextHighlightRange,
  type WorkspaceContextPolicySnapshot,
} from '@hexagon/protocol-ts'
import { demoSha256Hex } from './demoW3Seed'

export function capForkPermissionMode(mode?: SessionPermissionMode | null): SessionPermissionMode {
  return mode === 'read_only_plan' ? 'read_only_plan' : 'controlled_approval'
}

export function sanitizeHostPaths(text: string): string {
  return text.replace(/\/Users\/[^/\s]+/g, '[workspace]').replace(/\/home\/[^/\s]+/g, '[workspace]')
}

export function slugFilename(title: string, sessionId: string): string {
  const base = title
    .toLowerCase()
    .replace(/[^a-z0-9\u4e00-\u9fff]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 48)
  return `${base || sessionId}.md`
}

function findSnippetAndRanges(content: string, terms: string[]): { snippet: string; ranges: TextHighlightRange[] } | null {
  if (terms.length === 0) return null
  const lower = content.toLowerCase()
  const lowerTerms = terms.map((t) => t.toLowerCase())
  for (const term of lowerTerms) {
    if (!lower.includes(term)) return null
  }
  const firstPos = Math.min(...lowerTerms.map((t) => lower.indexOf(t)).filter((i) => i >= 0))
  let start = Math.max(0, firstPos - 48)
  if (start > 0 && content.charCodeAt(start) >= 0xdc00 && content.charCodeAt(start) <= 0xdfff) start -= 1
  let end = Math.min(content.length, start + MAX_HISTORY_SEARCH_SNIPPET_CHARS)
  if (end < content.length && content.charCodeAt(end - 1) >= 0xd800 && content.charCodeAt(end - 1) <= 0xdbff) end -= 1
  const snippet = `${start > 0 ? '…' : ''}${content.slice(start, end)}${end < content.length ? '…' : ''}`
  const snippetLower = snippet.toLowerCase()
  const rawRanges: TextHighlightRange[] = []
  for (const term of lowerTerms) {
    let idx = snippetLower.indexOf(term)
    while (idx >= 0) {
      rawRanges.push({ start_utf16: idx, end_utf16: idx + term.length })
      idx = snippetLower.indexOf(term, idx + Math.max(1, term.length))
    }
  }
  rawRanges.sort((a, b) => a.start_utf16 - b.start_utf16 || a.end_utf16 - b.end_utf16)
  const merged: TextHighlightRange[] = []
  for (const r of rawRanges) {
    const prev = merged[merged.length - 1]
    if (prev && r.start_utf16 <= prev.end_utf16) prev.end_utf16 = Math.max(prev.end_utf16, r.end_utf16)
    else merged.push({ ...r })
  }
  return { snippet, ranges: merged }
}

export function runDemoHistorySearch(
  sessions: Iterable<CanonicalSessionSnapshot>,
  req: {
    query: string
    session_id?: SessionId | null
    workspace_scope_id?: string | null
    include_archived?: boolean
    limit?: number | null
    offset?: number | null
  },
): { hits: HistorySearchHit[]; total_hits: number; has_more: boolean; elapsed_ms: number } {
  const startMs = Date.now()
  const terms = req.query.trim().split(/\s+/).filter(Boolean).slice(0, 12)
  if (terms.length === 0) return { hits: [], total_hits: 0, has_more: false, elapsed_ms: 0 }
  const includeArchived = Boolean(req.include_archived)
  const hits: HistorySearchHit[] = []
  for (const snap of sessions) {
    const summary = snap.summary
    if (req.session_id && summary.session_id !== req.session_id) continue
    if (!includeArchived && summary.archived) continue
    const wsScopeId = summary.workspace.kind !== 'unbound' ? summary.workspace.scope_id : null
    if (req.workspace_scope_id && wsScopeId !== req.workspace_scope_id) continue

    const titleMatch = findSnippetAndRanges(summary.title, terms)
    if (titleMatch) {
      hits.push({
        session_id: summary.session_id,
        session_title: summary.title,
        target: summary.target,
        workspace_scope_id: wsScopeId,
        doc_kind: 'title',
        seq: 0,
        bot_id: summary.target.kind === 'direct_bot' ? summary.target.bot_id : null,
        snippet: titleMatch.snippet,
        highlight_ranges: titleMatch.ranges,
        timestamp_ms: summary.updated_at_ms,
      })
    }
    for (const entry of snap.entries) {
      let docKind: HistorySearchDocKind | null = null
      let body = ''
      let botId: BotId | null = null
      if (entry.kind.kind === 'user_message') {
        docKind = 'user_message'
        body = entry.kind.text
      } else if (entry.kind.kind === 'assistant_message') {
        docKind = 'assistant_message'
        body = entry.kind.text
        botId = entry.kind.bot_id
      }
      if (!docKind) continue
      const matched = findSnippetAndRanges(body, terms)
      if (!matched) continue
      hits.push({
        session_id: summary.session_id,
        session_title: summary.title,
        target: summary.target,
        workspace_scope_id: wsScopeId,
        doc_kind: docKind,
        seq: entry.seq,
        bot_id: botId,
        snippet: matched.snippet,
        highlight_ranges: matched.ranges,
        timestamp_ms: entry.timestamp_ms,
      })
    }
  }
  hits.sort((a, b) => b.timestamp_ms - a.timestamp_ms || b.seq - a.seq)
  const limit = Math.min(Math.max(1, req.limit ?? DEFAULT_HISTORY_SEARCH_LIMIT), MAX_HISTORY_SEARCH_LIMIT)
  const offset = Math.min(Math.max(0, req.offset ?? 0), MAX_HISTORY_SEARCH_OFFSET)
  const page = hits.slice(offset, offset + limit)
  return {
    hits: page,
    total_hits: hits.length,
    has_more: offset + page.length < hits.length,
    elapsed_ms: Math.max(1, Date.now() - startMs),
  }
}

export function buildDemoSessionMarkdown(
  snap: CanonicalSessionSnapshot,
  bots: Bot[],
  includeToolSummaries: boolean,
): { markdown: string; sha256: string; filename: string } {
  const wsName = snap.summary.workspace.kind !== 'unbound' ? snap.summary.workspace.display_name : 'Unbound'
  const lines: string[] = [
    `# ${sanitizeHostPaths(snap.summary.title)}`,
    '',
    `- Session: \`${snap.summary.session_id}\``,
    `- Workspace: \`${sanitizeHostPaths(wsName)}\``,
    '',
  ]
  for (const entry of snap.entries) {
    if (entry.kind.kind === 'user_message') {
      lines.push(`## User (#${entry.seq})`, '', sanitizeHostPaths(entry.kind.text), '')
    } else if (entry.kind.kind === 'assistant_message') {
      const asstKind = entry.kind
      const botName = bots.find((b) => b.bot_id === asstKind.bot_id)?.display_name ?? asstKind.bot_id
      lines.push(`## ${botName} (#${entry.seq})`, '', sanitizeHostPaths(asstKind.text), '')
      if (includeToolSummaries && asstKind.tool_receipts.length > 0) {
        for (const r of asstKind.tool_receipts) {
          lines.push(`- Tool \`${r.tool_name}\`: ${sanitizeHostPaths(r.summary)}`)
        }
        lines.push('')
      }
    }
  }
  const markdown = lines.join('\n')
  return {
    markdown,
    sha256: demoSha256Hex(markdown),
    filename: slugFilename(snap.summary.title, snap.summary.session_id),
  }
}

export function sliceUtf8Chunk(
  text: string,
  offsetBytes: number,
  maxBytes: number,
): { chunk: string; totalBytes: number; nextOffset: number | null; done: boolean } {
  const allBytes = new TextEncoder().encode(text)
  const totalBytes = allBytes.length
  const safeOffset = Math.min(Math.max(0, offsetBytes), totalBytes)
  const safeMax = Math.min(Math.max(1, maxBytes), MAX_MEDIA_CHUNK_BYTES)
  if (safeOffset >= totalBytes) return { chunk: '', totalBytes, nextOffset: null, done: true }
  let end = Math.min(totalBytes, safeOffset + safeMax)
  while (end < totalBytes && end > safeOffset && (allBytes[end] & 0xc0) === 0x80) end -= 1
  if (end === safeOffset) end = Math.min(totalBytes, safeOffset + 4)
  const done = end >= totalBytes
  return { chunk: new TextDecoder().decode(allBytes.slice(safeOffset, end)), totalBytes, nextOffset: done ? null : end, done }
}

export function buildDemoWorkspacePolicy(
  snap: CanonicalSessionSnapshot,
  override?: Partial<WorkspaceContextPolicySnapshot>,
): WorkspaceContextPolicySnapshot {
  const ws = snap.summary.workspace
  const wsScopeId = ws.kind !== 'unbound' ? ws.scope_id : null
  const defaultFiles: DiscoveredInstructionFile[] = wsScopeId
    ? [
        {
          rel_path: 'AGENTS.md',
          status: 'loaded',
          byte_len: 3_420,
          included_bytes: 3_420,
          estimated_tokens: 855,
          sha256: demoSha256Hex(`agents:${wsScopeId}`),
        },
        {
          rel_path: 'CLAUDE.md',
          status: 'deduplicated',
          byte_len: 3_420,
          included_bytes: 0,
          estimated_tokens: 0,
          sha256: demoSha256Hex(`agents:${wsScopeId}`),
        },
      ]
    : []
  const defaultHexignore: HexignoreStatus = wsScopeId ? { kind: 'active', rule_count: 14 } : { kind: 'absent' }
  const base: WorkspaceContextPolicySnapshot = {
    session_id: snap.summary.session_id,
    workspace_scope_id: wsScopeId,
    instruction_files: defaultFiles,
    total_instruction_tokens: defaultFiles.reduce((acc, f) => acc + f.estimated_tokens, 0),
    hexignore_status: defaultHexignore,
    builtin_shield_active: true,
    shielded_entry_count: wsScopeId ? 7 : 0,
    scan_truncated: false,
  }
  return override ? { ...base, ...override, session_id: snap.summary.session_id } : base
}

export function seedDemoGroupTasks(
  baseTs: number,
): { tasks: Map<GroupTaskId, GroupTask>; commentsByTask: Map<GroupTaskId, GroupTaskComment[]> } {
  const tasks = new Map<GroupTaskId, GroupTask>()
  const seeded: GroupTask[] = [
    {
      task_id: 'gtask-seed-inprog',
      group_id: 'group-core',
      session_id: 'sess-demo-repo',
      title: 'Verify FTS5 CJK highlight ranges & chunked Markdown export',
      done_means: 'Zero UTF-16 surrogate splits on emoji/CJK snippets and deterministic SHA-256 export chunks.',
      status: 'in_progress',
      priority: 'high',
      owner_bot_id: 'bot-coder',
      linked_turn_id: 'turn-seed-1',
      linked_rel_paths: ['ui/src/stores/historySearchSlice.ts', 'ui/src/components/shell/GlobalSearchModal.tsx'],
      rev: 2,
      comment_count: 2,
      created_at_ms: baseTs - 600_000,
      updated_at_ms: baseTs - 15_000,
      active_tool_summary: 'Running vitest regression suite on GlobalSearchModal',
      started_at_ms: baseTs - 95_000,
    },
    {
      task_id: 'gtask-seed-needsyou',
      group_id: 'group-core',
      session_id: 'sess-demo-repo',
      title: 'Approve .hexignore fail-closed error copy for ContextWindowPopover',
      done_means: 'Confirm red fail-closed warning strip and neutral D37 pill alignment in light & dark themes.',
      status: 'needs_you',
      priority: 'high',
      owner_bot_id: 'bot-architect',
      linked_rel_paths: ['ui/src/components/chat/WorkspacePolicySection.tsx'],
      rev: 1,
      comment_count: 1,
      created_at_ms: baseTs - 480_000,
      updated_at_ms: baseTs - 45_000,
    },
    {
      task_id: 'gtask-seed-planned',
      group_id: 'group-core',
      session_id: null,
      title: 'Audit 7-locale i18n parity for session deep operations',
      done_means: 'npm run i18n passes with zero missing or extraneous keys across all 7 locales.',
      status: 'planned',
      priority: 'medium',
      owner_bot_id: 'bot-reviewer',
      linked_rel_paths: ['ui/src/i18n/locales/en.json'],
      rev: 1,
      comment_count: 0,
      created_at_ms: baseTs - 360_000,
      updated_at_ms: baseTs - 120_000,
    },
    {
      task_id: 'gtask-seed-done',
      group_id: 'group-core',
      session_id: 'sess-demo-repo',
      title: 'Migrate legacy client-side group task notes to daemon persistence',
      done_means: 'All group tasks flow exclusively through authoritative daemon RPCs and StreamTopic::GroupTasks.',
      status: 'done',
      priority: 'low',
      owner_bot_id: 'bot-architect',
      linked_rel_paths: ['ui/src/stores/groupTasksSlice.ts'],
      rev: 3,
      comment_count: 1,
      created_at_ms: baseTs - 900_000,
      updated_at_ms: baseTs - 240_000,
    },
  ]
  for (const tk of seeded) tasks.set(tk.task_id, tk)
  const commentsByTask = new Map<GroupTaskId, GroupTaskComment[]>([
    [
      'gtask-seed-inprog',
      [
        {
          comment_id: 'gcmt-seed-1',
          task_id: 'gtask-seed-inprog',
          author_kind: 'bot',
          author_bot_id: 'bot-coder',
          author_display: 'Coder',
          body: 'Verified UTF-16 range merging with overlapping CJK and emoji tokens.',
          reply_to_comment_id: null,
          created_at_ms: baseTs - 180_000,
        },
        {
          comment_id: 'gcmt-seed-2',
          task_id: 'gtask-seed-inprog',
          author_kind: 'system',
          author_bot_id: null,
          author_display: 'System',
          body: 'Status transitioned from planned to in_progress.',
          reply_to_comment_id: null,
          created_at_ms: baseTs - 95_000,
        },
      ],
    ],
    [
      'gtask-seed-needsyou',
      [
        {
          comment_id: 'gcmt-seed-3',
          task_id: 'gtask-seed-needsyou',
          author_kind: 'bot',
          author_bot_id: 'bot-architect',
          author_display: 'Architect',
          body: 'Waiting for sign-off on the fail-closed privacy shield warning wording.',
          reply_to_comment_id: null,
          created_at_ms: baseTs - 45_000,
        },
      ],
    ],
    [
      'gtask-seed-done',
      [
        {
          comment_id: 'gcmt-seed-4',
          task_id: 'gtask-seed-done',
          author_kind: 'user',
          author_bot_id: null,
          author_display: 'User',
          body: 'Confirmed clean removal from uiPrefsSlice and w3Types.',
          reply_to_comment_id: null,
          created_at_ms: baseTs - 240_000,
        },
      ],
    ],
  ])
  return { tasks, commentsByTask }
}
