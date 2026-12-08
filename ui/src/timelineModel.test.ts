import { describe, expect, it } from 'vitest'
import { memberTurn, buildRows, compactMarks, deriveWorkbenchStatus, markHighlights, nodeMarks, openTurn, openTurns, stampedByAutonomy, type HostNode, type StatusSources } from './timelineModel'
import { severityOf } from './decisions'
import type { EventKind, PendingQuestion, QueuedCard, TimelineItem } from './api'

const ev = (id: number, kind: EventKind, payload: Record<string, unknown> = {}, author?: string): TimelineItem => ({
  event: { id, project_id: 'p1', kind, agent_id: author ?? null, stage_run_id: null, payload, created_at: '' },
  message: author ? { id, author, body: 'hi', tokens: [], attachments: [], element_refs: [], model: null, created_at: '', thinking: '' } : null,
})

const q = (id: string, kind: QueuedCard['kind'], payload: Record<string, unknown> = {}): PendingQuestion => ({
  id, kind, agent_id: null, payload, state: 'queued',
})

describe('stampedByAutonomy', () => {
  it('只把 by=autonomy 当成自动通过，缺 by 的旧事件当人工', () => {
    expect(stampedByAutonomy({ by: 'autonomy' })).toBe(true)
    expect(stampedByAutonomy({ by: 'owner' })).toBe(false)
    expect(stampedByAutonomy({})).toBe(false)
    expect(stampedByAutonomy(undefined)).toBe(false)
  })
})

describe('buildRows', () => {
  it('folds a single indexed parent task call into the parent summary while a child shares its agent', () => {
    const record = { ...ev(20, 'tool_called', {tool:'tasks', input:{action:'list'}}, 'a0'), indexed_turn_id: 3 }
    const parent = { start_id: 3, end_id: 35, agent_id:'a0', started_at:'', ended_at:'', failed:false, tool_call_count:1 }
    const child = { ...parent, start_id:15, end_id:25 }
    expect(memberTurn(record)).toBe(3)
    const rows = buildRows([record],'all',{boundary_pairs:[],chapter_base:0,turn_windows:[child,parent]})
    expect(rows.map(row=>[row.type,row.idx])).toEqual([['turnsummary',35]])
  })
  it('keeps an intentional interruption neutral in both local and host turn summaries', () => {
    // A host window's failed flag also covers deliberate interruption. Only
    // its exact visible stop record overrides it; unknown failures stay errors.
    const timeline = [ev(1, 'turn_started'), ev(2, 'tool_called', { tool: 'fs_read' }),
      ev(3, 'tool_result'), ev(4, 'turn_failed', { outcome: 'Ok(Interrupted)' })]
    const host = { boundary_pairs: [], chapter_base: 0, turn_windows: [{ start_id: 1, end_id: 4,
      agent_id: null, started_at: '', ended_at: '', failed: true, tool_call_count: 1 }] }
    for (const page of [undefined, host]) {
      const summary = buildRows(timeline, 'all', page).find(row => row.type === 'turnsummary')
      expect(summary?.type === 'turnsummary' && summary.failed).toBe(false)
    }
    for (const outcome of ['refused: HTTP 400', 'Err(Exec("Interrupted"))']) {
      const failure = [...timeline.slice(0, 3), ev(4, 'turn_failed', { outcome })]
      const summary = buildRows(failure, 'all', host).find(row => row.type === 'turnsummary')
      expect(summary?.type === 'turnsummary' && summary.failed).toBe(true)
    }
  })
  it('does not send result-only zero-height rows to Virtuoso after a permission boundary', () => {
    const rows = buildRows([
      ev(1, 'tool_called', { tool: 'fs_write', seq: 'x' }),
      ev(2, 'permission_allowed'),
      ev(3, 'tool_result', { seq: 'x', ok: true }),
    ], 'all')
    expect(rows.map((r) => r.type)).toEqual(['toolgroup', 'item'])
  })
  const tl = [
    ev(1, 'stage_started', { stage: '实现' }),
    ev(2, 'tool_called', { tool: 'read' }),
    ev(3, 'tool_result'),
    ev(4, 'tool_called', { tool: 'write' }),
    ev(5, 'agent_message', {}, 'a1'),
    ev(6, 'permission_asked'),
  ]

  it('folds consecutive tool events into one group row', () => {
    const rows = buildRows(tl, 'all')
    expect(rows.map((r) => r.type)).toEqual(['item', 'toolgroup', 'item', 'item'])
    const g = rows[1]
    expect(g.type === 'toolgroup' && g.items.length).toBe(3)
  })

  it('keeps a pm route line out of a system-event fold', () => {
    const rows = buildRows([
      ev(1, 'pm_routed', { role: '后端', held: false, rejected: false }),
      ev(2, 'system', { kind: 'request_envelope' }),
      ev(3, 'system', { kind: 'request_envelope' }),
      ev(4, 'system', { kind: 'request_envelope' }),
    ], 'all')
    expect(rows.map((r) => r.type)).toEqual(['item', 'sysgroup'])
    expect(rows[0].type === 'item' && rows[0].item.event.kind).toBe('pm_routed')
    const dec = buildRows([ev(1, 'pm_routed', { role: '后端' })], 'decisions')
    expect(dec).toHaveLength(1)
  })

  it('artist speech stays visible under every filter (ticket 33 P2)', () => {
    // 票 19 / 28 / 20 的画师发言是 system 事件、不带 message；原来「消息」「决策」档把它们连按钮一起筛掉。
    const artist = [
      ev(1, 'system', { kind: 'artist_image_model_missing' }),
      ev(2, 'system', { kind: 'artist_prompt_failed' }),
      ev(3, 'system', { kind: 'artist_avatar_proposal', proposal_id: 'p1' }),
      ev(4, 'system', { kind: 'tool_execution_started' }),
    ]
    for (const filter of ['all', 'messages', 'decisions', 'story'] as const) {
      const ids = buildRows(artist, filter)
        .filter((r) => r.type === 'item')
        .map((r) => (r as { item: TimelineItem }).item.event.id)
      expect(ids.slice(0, 3), filter).toEqual([1, 2, 3])
    }
  })

  it('filters messages and decisions', () => {
    const msgs = buildRows(tl, 'messages')
    expect(msgs).toHaveLength(1)
    expect(msgs[0].type === 'item' && msgs[0].item.event.kind).toBe('agent_message')
    const dec = buildRows(tl, 'decisions')
    expect(dec).toHaveLength(1)
    expect(dec[0].type === 'item' && dec[0].item.event.kind).toBe('permission_asked')
  })

  it('ui-audit 票 05：高危 system 子类提出折叠组外，始终可见', () => {
    const sys = (id: number, kind: string) => ev(id, 'system', { kind })
    const tl = [
      sys(1, 'provider_retry'),
      sys(2, 'known_world'),
      sys(3, 'invariant_violation'), // 高危——不得被吞
      sys(4, 'request_envelope'),
      sys(5, 'tool_breaker'),        // 高危——不得被吞
      sys(6, 'steering_injected'),
      sys(7, 'context_denied'),      // 高危——不得被吞
      sys(8, 'judge_verdict'),
    ]
    const rows = buildRows(tl, 'all')
    // 高危行把折叠切成若干段；每段 <3 不折，高危行本身永为 item
    const high = [3, 5, 7]
    for (const id of high) {
      const r = rows.find((x) => x.type === 'item' && x.item.event.id === id)
      expect(r, `event ${id} must render standalone`).toBeTruthy()
    }
    // 低危段 1-2 两条不够 3 → 各自独立行；8 单条独立
    expect(rows.filter((r) => r.type === 'sysgroup')).toHaveLength(0)
    expect(rows).toHaveLength(8)
  })

  it('ui-audit 票 05：低危 system 连续 ≥3 仍折叠', () => {
    const sys = (id: number, kind: string) => ev(id, 'system', { kind })
    const tl = [sys(1, 'provider_retry'), sys(2, 'known_world'), sys(3, 'request_envelope'), sys(4, 'steering_injected')]
    const rows = buildRows(tl, 'all')
    expect(rows).toHaveLength(1)
    expect(rows[0].type).toBe('sysgroup')
    expect(rows[0].type === 'sysgroup' && rows[0].items).toHaveLength(4)
  })
})

describe('nodeMarks', () => {
  it('collects semantic nodes and pins pending first', () => {
    const tl = [
      ev(1, 'stage_started', { stage: '实现' }),
      ev(2, 'tool_called'),
      ev(3, 'artifact_delivered', { path: 'a/b.md' }),
      ev(4, 'stamped'),
      ev(5, 'flag_submitted', { flag_id: 'f1' }),
    ]
    const rows = buildRows(tl, 'all')
    const marks = nodeMarks(tl, rows, 2)
    // ui-redesign 票 06（ADR 0088 节点轨节，interaction §5）：轨道按时间从上到下，待决刻度代表「现在」，
    // 从首位移到末位、点开的是待决坞；原断言 marks[0] 为待决。
    expect(marks.at(-1)!.pending).toBe(true)
    expect(marks.at(-1)!.rowIdx).toBe(-1)
    expect(marks.at(-1)!.tone).toBe('warn')
    expect(marks.map((m) => m.icon)).toEqual(['stamp', 'artifact', 'check', 'flag', 'warn'])
    expect(marks[0].label).toBe('实现')
    // tool_called 不进刻度
    expect(marks).toHaveLength(5)
  })

  it('刻度长度表示层级：阶段 s、负责人发言 m、事件 e', () => {
    const tl = [
      ev(1, 'stage_started', { stage: '实现' }),
      { ...ev(2, 'owner_message', {}, 'owner'), message: { id: 2, author: 'owner', body: '先做列表页\n再说', tokens: [], attachments: [], element_refs: [], model: null, created_at: '', thinking: '' } } as TimelineItem,
      ev(3, 'artifact_delivered', { path: 'src/TodoList.tsx' }),
      ev(4, 'stamped', { stage: '实现' }),
    ]
    const marks = nodeMarks(tl, buildRows(tl, 'all'), 0)
    expect(marks.map((m) => [m.type, m.tier])).toEqual([['stage', 's'], ['owner', 'm'], ['deliver', 'e'], ['stamp', 's']])
    expect(marks[1].label).toBe('先做列表页')
    expect(marks[1].summary).toBe('先做列表页\n再说')
    expect(marks.every((m) => m.rowIdx >= 0)).toBe(true)
  })

  it('新增三类节点：负责人发言、托管决定（mg）、失败（未恢复的 turn_failed 与停止的模型请求，err）', () => {
    const tl = [
      ev(1, 'owner_message', {}, 'owner'),
      ev(2, 'system', { kind: 'managed_decision', card_kind: 'permission', action: 'allow', reason: '只读命令' }, 'fe'),
      ev(3, 'turn_failed', { error: 'provider 500' }, 'fe'),
      ev(4, 'turn_failed', { error: 'transient' }, 'be'),
      ev(5, 'turn_finished', {}, 'be'),
      ev(6, 'system', { kind: 'model_request_failed', recovery_id: 'r1', error: 'quota' }),
      ev(7, 'system', { kind: 'model_request_failed', recovery_id: 'r2' }),
      ev(8, 'system', { kind: 'model_request_recovered', recovery_id: 'r2' }),
    ]
    // message 作者为 Agent 的普通发言不是节点
    tl[1] = { ...tl[1], message: null }
    tl[2] = { ...tl[2], message: null }
    tl[3] = { ...tl[3], message: null }
    tl[4] = { ...tl[4], message: null }
    const marks = nodeMarks(tl, buildRows(tl, 'all'), 0)
    expect(marks.map((m) => [m.eventId, m.type, m.tone])).toEqual([
      [1, 'owner', undefined], [2, 'managed', 'mg'], [3, 'failed', 'err'], [6, 'failed', 'err'],
    ])
    expect(marks[1].label).toBe('permission · allow')
    expect(marks[1].summary).toBe('只读命令')
  })

  it('托管事项不进待决刻度：托管决定只出 mg，待决数取宿主已排除托管的 owner_pending', () => {
    const tl = [ev(1, 'system', { kind: 'managed_decision', card_kind: 'permission', action: 'allow' })]
    // 宿主的 owner_pending 读已把托管处理中的事项排除：托管中待决数为 0
    const marks = nodeMarks(tl, buildRows(tl, 'all'), 0)
    expect(marks.some((m) => m.tone === 'warn' || m.pending)).toBe(false)
    expect(marks.map((m) => m.tone)).toEqual(['mg'])
  })

  it('跟随时间线筛选：与 buildRows 同一口径', () => {
    const tl = [
      ev(1, 'stage_started', { stage: '实现' }),
      ev(2, 'owner_message', {}, 'owner'),
      ev(3, 'flag_submitted', { flag_id: 'f1' }),
      ev(4, 'system', { kind: 'managed_decision', action: 'allow' }),
    ]
    const types = (filter: 'all' | 'messages' | 'decisions') =>
      nodeMarks(tl, buildRows(tl, filter), 1, { filter }).map((m) => m.type)
    expect(types('all')).toEqual(['stage', 'owner', 'flag', 'managed', 'pending'])
    expect(types('messages')).toEqual(['owner', 'pending'])
    expect(types('decisions')).toEqual(['flag', 'pending'])
  })

  // gap A1（2026-10-15）：三类新节点改由宿主节点读给出、覆盖全历史；原「三类新节点只取已加载窗口」断言随之改写。
  it('宿主节点覆盖未加载的历史（四类都有，rowIdx -1）；水位之后的新事件从已加载窗口补上', () => {
    const host = (event_id: number, kind: HostNode['kind'], cls: HostNode['class'], label: string, agent_id: string | null = null): HostNode =>
      ({ event_id, kind, class: cls, label, summary: null, agent_id, created_at: '2026-10-15 09:00:00' })
    const tl = [{ ...ev(30, 'artifact_delivered', { path: 'a.md' }, 'fe'), message: null }, ev(31, 'owner_message', {}, 'owner')]
    const marks = nodeMarks(tl, buildRows(tl, 'all'), 0, { hostWatermark: 30, hostNodes: [
      host(2, 'stage_started', 'milestone', '设计'),
      host(3, 'owner_message', 'owner', '先做登录'),
      host(4, 'system', 'managed', 'permission · allow'),
      host(5, 'turn_failed', 'failed', 'provider 500', 'be'),
      host(30, 'artifact_delivered', 'milestone', 'a.md', 'fe'),
    ] })
    expect(marks.map((m) => [m.eventId, m.type, m.tone, m.rowIdx])).toEqual([
      [2, 'stage', undefined, -1], [3, 'owner', undefined, -1], [4, 'managed', 'mg', -1], [5, 'failed', 'err', -1],
      [30, 'deliver', undefined, 0], [31, 'owner', undefined, 1],
    ])
    expect(marks[3].agentId).toBe('be')
    expect(marks[4].agentId).toBe('fe')
  })

  it('宿主未交出的失败（已恢复）不会被窗口派生补回', () => {
    const tl = [{ ...ev(3, 'turn_failed', { error: 'x' }, 'fe'), message: null }]
    // 宿主水位 ≥ 3 且没有这个节点 = 宿主判定已恢复 / 已撤掉
    expect(nodeMarks(tl, buildRows(tl, 'all'), 0, { hostNodes: [], hostWatermark: 9 })).toEqual([])
  })
})

describe('compactMarks', () => {
  const mark = (id: number, tier: 's' | 'm' | 'e', tone?: 'err' | 'warn' | 'mg') =>
    ({ eventId: id, rowIdx: id, icon: 'flag' as const, label: String(id), tier, type: 'flag' as const, tone })
  it('不超上限时原样返回', () => {
    const marks = [mark(1, 's'), mark(2, 'e')]
    expect(compactMarks(marks, 40)).toBe(marks)
  })
  it('超出时合并相邻事件刻度，阶段与负责人发言始终保留，合并刻度带最严重的色', () => {
    const marks = [mark(1, 's'), mark(2, 'e'), mark(3, 'e', 'mg'), mark(4, 'e', 'err'), mark(5, 'm'), mark(6, 'e'), mark(7, 's')]
    const out = compactMarks(marks, 5)
    expect(out.map((m) => [m.tier, m.type])).toEqual([['s', 'flag'], ['e', 'events'], ['m', 'flag'], ['e', 'flag'], ['s', 'flag']])
    expect(out[1].merged).toHaveLength(3)
    expect(out[1].tone).toBe('err')
    expect(out[1].eventId).toBe(2)
  })
})

describe('markHighlights', () => {
  const mark = (rowIdx: number) => ({ rowIdx, icon: 'flag' as const, label: '', tier: 'e' as const, type: 'flag' as const })
  it('视口内刻度提亮，最贴近视口中线的一道为 cur', () => {
    const marks = [mark(0), mark(10), mark(14), mark(30), mark(-1)]
    expect(markHighlights(marks, { start: 8, end: 20 })).toEqual([undefined, 'in', 'cur', undefined, undefined])
    expect(markHighlights(marks, null)).toEqual([undefined, undefined, undefined, undefined, undefined])
  })
})

describe('severityOf', () => {
  it('orders push > stage stamp > escalation > permission > proposal stamp', () => {
    const order = [
      q('p', 'push'),
      q('s', 'stamp', { run_id: 'r1' }),
      q('e', 'escalation'),
      q('a', 'permission'),
      q('x', 'stamp', { proposal_id: 'pr1' }),
    ]
    const sorted = [...order].sort((a, b) => severityOf(a) - severityOf(b))
    expect(sorted.map((x) => x.id)).toEqual(['p', 's', 'e', 'a', 'x'])
    // stage stamp 与 proposal stamp 区分
    expect(severityOf(q('a', 'stamp', { run_id: 'r' }))).toBeLessThan(severityOf(q('b', 'stamp', { proposal_id: 'x' })))
  })
})

import { diffLines, parseUnifiedDiff, extractDiffBlock } from './diff'

describe('diffLines', () => {
  it('marks inserts and deletes around shared context', () => {
    const ops = diffLines(['a', 'b', 'c'], ['a', 'x', 'c'])
    expect(ops).toEqual([
      { type: 'eq', text: 'a' },
      { type: 'del', text: 'b' },
      { type: 'ins', text: 'x' },
      { type: 'eq', text: 'c' },
    ])
  })

  it('handles pure append', () => {
    const ops = diffLines(['a'], ['a', 'b'])
    expect(ops.filter((o) => o.type === 'ins')).toHaveLength(1)
    expect(ops.filter((o) => o.type === 'del')).toHaveLength(0)
  })
})

describe('parseUnifiedDiff / extractDiffBlock', () => {
  it('parses +/- prefixed lines', () => {
    const ops = parseUnifiedDiff('-old\n+new\n same')
    expect(ops.map((o) => o.type)).toEqual(['del', 'ins', 'eq'])
  })
  it('extracts fenced diff block from artifact body', () => {
    const body = '# 提案\n\n```diff\n-a\n+b\n```\n\nend'
    expect(extractDiffBlock(body)).toBe('-a\n+b')
    expect(extractDiffBlock('no block')).toBeNull()
  })
})

describe('story 档（ui-audit 票 18 / 方向卡 3）', () => {
  const mk = (id: number, kind: string, msg = false): TimelineItem => ({
    event: { id, project_id: 'p1', kind, agent_id: 'a1', stage_run_id: null, payload: kind === 'turn_started' ? { stage: 'build' } : {}, created_at: '' },
    message: msg ? { id, author: 'a1', body: 'hi', tokens: [], attachments: [], element_refs: [], model: null, created_at: '', thinking: '' } : null,
  }) as unknown as TimelineItem

  it('toolgroup/sysgroup 全移除；高危子类豁免可见；turn_started 成章', () => {
    const rows = buildRows([
      mk(1, 'turn_started'),
      mk(2, 'agent_message', true),
      mk(3, 'tool_called'),
      mk(4, 'tool_result'),
      mk(5, 'system'),                       // 普通 sys → 移除
      mk(6, 'system'),                       // 同上（凑组）
      mk(7, 'system'),
      { ...mk(8, 'system'), event: { ...mk(8, 'system').event, payload: { kind: 'invariant_violation' } } }, // 高危豁免
      mk(9, 'turn_started'),
      mk(10, 'agent_message', true),
    ], 'story')
    expect(rows.every((r) => r.type !== 'toolgroup' && r.type !== 'sysgroup')).toBe(true)
    const chapters = rows.filter((r) => r.type === 'chapter')
    expect(chapters.length).toBe(2)
    expect(chapters[0]).toMatchObject({ n: 1, agentId: 'a1', stage: 'build' })
    const items = rows.filter((r) => r.type === 'item').map((r) => (r as { item: TimelineItem }).item.event.id)
    expect(items).toEqual([2, 8, 10]) // 消息 + 高危豁免；普通 sys 与 tool 全不见
  })
})

describe('回合摘要行（exec-cards 票 03）', () => {
  const t = (id: number, kind: EventKind, at: string, payload: Record<string, unknown> = {}): TimelineItem => ({
    event: { id, project_id: 'p1', kind, agent_id: 'a1', stage_run_id: null, payload, created_at: at },
    message: kind === 'agent_message'
      ? { id, author: 'a1', body: 'hi', tokens: [], attachments: [], element_refs: [], model: null, created_at: at, thinking: '' }
      : null,
  })

  it('已收束回合的执行行收成一条摘要行（占最后被折行槽位），消息行原位保留', () => {
    const rows = buildRows([
      t(1, 'turn_started', '2026-01-01T00:00:00Z'),
      t(2, 'tool_called', '2026-01-01T00:00:01Z', { tool: 'fs_read' }),
      t(3, 'tool_result', '2026-01-01T00:00:02Z', { ok: true }),
      t(4, 'tool_called', '2026-01-01T00:00:03Z', { tool: 'bash' }),
      t(5, 'system', '2026-01-01T00:00:04Z', { kind: 'provider_retry' }),
      t(6, 'system', '2026-01-01T00:00:05Z', { kind: 'known_world' }),
      t(7, 'system', '2026-01-01T00:00:06Z', { kind: 'request_envelope' }),
      t(8, 'agent_message', '2026-01-01T00:00:40Z'),
      t(9, 'turn_finished', '2026-01-01T00:00:42Z'),
    ], 'all')
    // 摘要行收在最后一个执行组与最终回复之间（Cursor 语法）；消息/边界行原位
    expect(rows.map((r) => r.type)).toEqual(['item', 'turnsummary', 'item', 'item'])
    const s = rows[1]
    if (s.type !== 'turnsummary') throw new Error('expected turnsummary')
    expect(s.calls).toBe(2) // 按 tool_called 计数
    expect(s.secs).toBe(42)
    expect(s.failed).toBe(false)
    // toolgroup + sysgroup 两副被折行都在摘要行里
    expect(s.folded.map((r) => r.type)).toEqual(['toolgroup', 'sysgroup'])
    expect(rows[2].type === 'item' && rows[2].item.event.kind).toBe('agent_message')
  })

  it('未收束回合永不折叠——执行中过程必须可见', () => {
    const rows = buildRows([
      t(1, 'turn_started', '2026-01-01T00:00:00Z'),
      t(2, 'tool_called', '2026-01-01T00:00:01Z', { tool: 'fs_read' }),
      t(3, 'tool_result', '2026-01-01T00:00:02Z'),
    ], 'all')
    expect(rows.map((r) => r.type)).toEqual(['item', 'toolgroup'])
  })

  it('turn_failed 窗口产出 failed 标记的摘要行', () => {
    const rows = buildRows([
      t(1, 'turn_started', '2026-01-01T00:00:00Z'),
      t(2, 'tool_called', '2026-01-01T00:00:01Z', { tool: 'bash' }),
      t(3, 'tool_result', '2026-01-01T00:00:02Z', { ok: false }),
      t(4, 'turn_failed', '2026-01-01T00:00:05Z'),
    ], 'all')
    const s = rows.find((r) => r.type === 'turnsummary')
    expect(s && s.type === 'turnsummary' && s.failed).toBe(true)
  })

  it('all 档之外不产生摘要行；跨界组（含边界事件的 sysgroup）保持原位', () => {
    const tl = [
      t(1, 'turn_started', '2026-01-01T00:00:00Z'),
      t(2, 'tool_called', '2026-01-01T00:00:01Z'),
      t(3, 'tool_result', '2026-01-01T00:00:02Z'),
      t(4, 'agent_message', '2026-01-01T00:00:03Z'),
      t(5, 'turn_finished', '2026-01-01T00:00:04Z'),
    ]
    expect(buildRows(tl, 'messages').every((r) => r.type === 'item')).toBe(true)
    expect(buildRows(tl, 'decisions').every((r) => r.type === 'item')).toBe(true)
    // turn_started 被吸进 sysgroup（连续 sys 事件）：该组跨界不折
    const rows = buildRows([
      t(1, 'system', '2025-12-31T23:59:58Z', { kind: 'provider_retry' }),
      t(2, 'turn_started', '2026-01-01T00:00:00Z'),
      t(3, 'system', '2026-01-01T00:00:01Z', { kind: 'known_world' }),
      t(4, 'system', '2026-01-01T00:00:02Z', { kind: 'request_envelope' }),
      t(5, 'turn_finished', '2026-01-01T00:00:10Z'),
    ], 'all')
    expect(rows.some((r) => r.type === 'sysgroup')).toBe(true)
    expect(rows.some((r) => r.type === 'turnsummary')).toBe(false)
  })

  it('并发回合交错不串窗：各 agent 的执行行折进各自摘要（串窗回归）', () => {
    // 曾错在单栈开窗——A 的 finished 把 B 的窗关掉，B 的调用折进 A 的摘要。
    const ta = (id: number, kind: EventKind, agent: string, at: string): TimelineItem => ({
      event: { id, project_id: 'p1', kind, agent_id: agent, stage_run_id: null, payload: {}, created_at: at },
      message: null,
    })
    const rows = buildRows([
      ta(1, 'turn_started', 'a1', '2026-01-01T00:00:00Z'),
      ta(2, 'turn_started', 'a2', '2026-01-01T00:00:01Z'),
      ta(3, 'tool_called', 'a1', '2026-01-01T00:00:02Z'),
      ta(4, 'tool_result', 'a1', '2026-01-01T00:00:03Z'),
      // toolgroup 合组不看 agent——两家的调用直接相邻会并成混 agent 组，
      // 整组拒折（保守对）。插一条非工具行把两家的组断开。
      { event: { id: 5, project_id: 'p1', kind: 'system', agent_id: null, stage_run_id: null, payload: { kind: 'known_world' }, created_at: '2026-01-01T00:00:04Z' }, message: null },
      ta(6, 'tool_called', 'a2', '2026-01-01T00:00:05Z'),
      ta(7, 'tool_result', 'a2', '2026-01-01T00:00:06Z'),
      ta(8, 'turn_finished', 'a2', '2026-01-01T00:00:08Z'),  // a2 先收
      ta(9, 'turn_finished', 'a1', '2026-01-01T00:00:20Z'),
    ], 'all')
    const sums = rows.filter((r) => r.type === 'turnsummary')
    expect(sums.length).toBe(2)
    const a1 = sums.find((r) => r.type === 'turnsummary' && r.agentId === 'a1')!
    const a2 = sums.find((r) => r.type === 'turnsummary' && r.agentId === 'a2')!
    expect(a1.type === 'turnsummary' && a1.calls).toBe(1)
    expect(a1.type === 'turnsummary' && a1.secs).toBe(20)
    expect(a2.type === 'turnsummary' && a2.calls).toBe(1)
    expect(a2.type === 'turnsummary' && a2.secs).toBe(7)
  })
})

describe('deriveWorkbenchStatus（hands-free 票 06）', () => {
  const base = (): StatusSources => ({
    stages: [
      { stage: '规格', seq: 1, state: 'done' },
      { stage: '实现', seq: 2, state: 'active' },
    ],
    team: [{ id: 'a1', role: '后端开发' }],
    timeline: [],
    streams: {},
    thinkings: {},
    streamDone: {},
  })

  it('阶段、在跑角色和当前工具来自工作台，不读模型自述的计划', () => {
    const src = base()
    src.streams = { a1: { 1: '正在写' } }
    src.timeline = [
      ev(1, 'turn_started', {}, 'a1'),
      ev(2, 'agent_message', {}, 'a1'),
      ev(3, 'tool_called', { tool: 'fs_read' }, 'a1'),
    ]
    src.timeline[1].message = {
      id: 2, author: 'a1', tokens: [], attachments: [], element_refs: [], model: null, created_at: '',
      body: '计划：阶段是发布，下一步用 fs_write',
      thinking: '',
    }
    const st = deriveWorkbenchStatus(src)
    expect(st).toEqual({ stage: '实现', role: '后端开发', tool: 'fs_read' })
  })

  it('工具结果或权限询问之后不再显示该工具', () => {
    const src = base()
    src.timeline = [
      ev(1, 'turn_started', {}, 'a1'),
      ev(2, 'tool_called', { tool: 'fs_read' }, 'a1'),
      ev(3, 'tool_result', {}, 'a1'),
    ]
    expect(deriveWorkbenchStatus(src).tool).toBeNull()
    src.timeline = [
      ev(1, 'turn_started', {}, 'a1'),
      ev(2, 'tool_called', { tool: 'fs_write' }, 'a1'),
      ev(3, 'permission_asked', { tool: 'fs_write' }, 'a1'),
    ]
    expect(deriveWorkbenchStatus(src).tool).toBeNull()
  })

  it('没有进行中的回合时不编造角色和工具', () => {
    const src = base()
    src.timeline = [
      ev(1, 'turn_started', {}, 'a1'),
      ev(2, 'turn_finished', {}, 'a1'),
    ]
    expect(deriveWorkbenchStatus(src)).toEqual({ stage: '实现', role: null, tool: null })
  })

  it('多个 active 阶段取序号最大的', () => {
    const src = base()
    src.stages.push({ stage: '复审', seq: 3, state: 'active' })
    expect(deriveWorkbenchStatus(src).stage).toBe('复审')
  })
})

// Live acceptance #17: shutdown during a waiting-stamp turn left a ghost
// busy indicator even after sleeping the team and opening the next stage.
describe('openTurns lifecycle boundaries', () => {
  it('uses the latest start when an existing agent opens a newer turn', () => {
    expect(openTurn([ev(1, 'turn_started', {}, 'one'), ev(2, 'turn_started', {}, 'two'), ev(3, 'turn_started', {}, 'one')]).agentId).toBe('one')
  })
  it.each(['team_slept', 'stage_started'] as const)('retires old turns at %s but keeps later work visible', (kind) => {
    const timeline = [ev(1, 'turn_started', {}, 'old'), ev(2, kind), ev(3, 'turn_started', {}, 'new')]
    expect([...openTurns(timeline).keys()]).toEqual(['new'])
  })
  it('finishing one concurrent agent does not hide another', () => {
    expect([...openTurns([ev(1, 'turn_started', {}, 'one'), ev(2, 'turn_started', {}, 'two'), ev(3, 'turn_finished', {}, 'one')]).keys()]).toEqual(['two'])
  })
})

// Live acceptance: event1000 is an old fs_read call; its result is page3.
it('history prefixes never claim live work, but current streamed output remains visible', () => {
  const src: StatusSources = { stages: [], team: [{ id: 'qa', role: 'QA' }],
    timeline: [ev(969, 'turn_started', {}, 'qa'), ev(1000, 'tool_called', { tool: 'fs_read' }, 'qa')],
    streams: {}, thinkings: {}, streamDone: {}, timelineCaughtUp: false }
  expect(deriveWorkbenchStatus(src)).toEqual({ stage: null, role: null, tool: null })
  expect(openTurns(src.timeline, false).size).toBe(0)
  src.streams = { qa: { 0: 'Current response' } }
  expect(deriveWorkbenchStatus(src)).toEqual({ stage: null, role: 'QA', tool: null })
  src.timelineCaughtUp = true
  expect(deriveWorkbenchStatus(src).tool).toBe('fs_read')
  src.timeline.push(ev(1001, 'tool_result', {}, 'qa'), ev(1006, 'turn_failed', {}, 'qa'))
  src.streams = {}
  expect(deriveWorkbenchStatus(src).role).toBeNull()
})

it('locates the original recovery or receipt even after the same item acquired a later outcome', () => {
  const timeline = [
    ev(1, 'tool_called', { action_id:'a' }), ev(2, 'tool_result', { action_id:'a', state:'unknown' }),
    ev(3, 'tool_result', { action_id:'a', state:'failed' }),
    ev(4, 'system', {kind:'model_request_failed', recovery_id:'r'}),
    ev(5, 'system', {kind:'model_request_recovered', recovery_id:'r'}),
  ]
  for(const exact of [2,4]){
    const rows=buildRows(timeline,'all',undefined,exact)
    expect(rows.some(r=>r.type==='item' && r.item.event.id===exact)).toBe(true)
  }
  expect(buildRows(timeline,'all').some(r=>r.type==='item' && r.idx===4)).toBe(false)
})
