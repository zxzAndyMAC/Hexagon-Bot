import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useUiStore } from './store'
import { api, type TimelineItem, type TurnDelta } from './api'
import type { TimelineFacts } from './gen/TimelineFacts'
const originalRefreshFast = useUiStore.getState().refreshFast
const emptyFacts = (latest_event_id = 0, fields: Partial<TimelineFacts> = {}): TimelineFacts => ({
  project_root: '/project', latest_event_id, active_turns: [], latest_contexts: [],
  latest_agent_messages: [], latest_plans: [], settled_tool_streams: [], approval_mode_revision: 0,
  latest_turn_start_id: null, steered_message_ids: [], ...fields,
})
beforeEach(() => useUiStore.setState({ projectRoot: '/project', timelineFacts: emptyFacts(), refreshFast: originalRefreshFast }))

describe('共享原语（ui-audit 票 01）', () => {
  beforeEach(() => useUiStore.setState({ toasts: [], modalScope: 'workbench' }))

  it('modalScope 切换与复位', () => {
    const s = useUiStore.getState()
    s.setModalScope('settings')
    expect(useUiStore.getState().modalScope).toBe('settings')
    s.setModalScope('workbench')
    expect(useUiStore.getState().modalScope).toBe('workbench')
  })

  // 票 13（A18 Sonner 形制，ADR 0051 规范为准）：store 只入栈不计时——约 3.5s 消失与悬停暂停归 ToastHost/Sonner
  // （见 ToastHost.test「约 3.5s 后出队」）。原断言「store 3.6s 后自动清空」随之改为「不自行清空，dismissToast 出队」。
  it('pushToast 入栈；寿命归 ToastHost，dismissToast 出队', () => {
    vi.useFakeTimers()
    try {
      const s = useUiStore.getState()
      s.pushToast('失败一', 'err')
      s.pushToast('完成', 'ok', { action: { label: '撤回', run: () => {} } })
      expect(useUiStore.getState().toasts).toHaveLength(2)
      expect(useUiStore.getState().toasts[0].tone).toBe('err')
      expect(useUiStore.getState().toasts[1].action?.label).toBe('撤回')
      vi.advanceTimersByTime(3600)
      expect(useUiStore.getState().toasts).toHaveLength(2)
      for (const t of useUiStore.getState().toasts) s.dismissToast(t.id)
      expect(useUiStore.getState().toasts).toHaveLength(0)
    } finally {
      vi.useRealTimers()
    }
  })

  it('dismissToast 点击提前关闭', () => {
    vi.useFakeTimers()
    try {
      useUiStore.getState().pushToast('x')
      const id = useUiStore.getState().toasts[0].id
      useUiStore.getState().dismissToast(id)
      expect(useUiStore.getState().toasts).toHaveLength(0)
    } finally {
      vi.useRealTimers()
    }
  })
})

const d = (over: Partial<TurnDelta>): TurnDelta => ({
  agent_id: 'a1',
  stage_run_id: null,
  call: 0,
  reset: false,
  done: false,
  waiting: false,
  text: '',
  thinking: '',
  ...over,
})

describe('applyDelta（turn-streaming 票 03）', () => {
  beforeEach(() => useUiStore.setState({ streams: {}, thinkings: {}, streamDone: {}, waitingSince: {} }))

  it('文本增量按序累积', () => {
    const s = useUiStore.getState()
    s.applyDelta(d({ text: '你好' }))
    s.applyDelta(d({ text: '世界' }))
    expect(useUiStore.getState().streams.a1[0]).toBe('你好世界')
  })

  it('新一轮 call 分段，互不串扰', () => {
    const s = useUiStore.getState()
    s.applyDelta(d({ call: 0, text: '方案' }))
    s.applyDelta(d({ call: 1, text: '执行' }))
    expect(useUiStore.getState().streams.a1).toEqual({ 0: '方案', 1: '执行' })
  })

  it('reset 清掉本 call 已收文本（瞬时重试重吐全文）', () => {
    const s = useUiStore.getState()
    s.applyDelta(d({ text: '半截' }))
    s.applyDelta(d({ reset: true }))
    s.applyDelta(d({ text: '完整' }))
    expect(useUiStore.getState().streams.a1[0]).toBe('完整')
  })

  it('思考增量与正文分列累积；空思考不造缓冲（hands-free 票 06）', () => {
    const s = useUiStore.getState()
    s.applyDelta(d({ thinking: '先想' }))
    s.applyDelta(d({ thinking: '清楚' }))
    s.applyDelta(d({ text: '再答' }))
    const st = useUiStore.getState()
    expect(st.thinkings.a1[0]).toBe('先想清楚')
    expect(st.streams.a1[0]).toBe('再答')
  })

  it('没有思考文本时不留下思考缓冲', () => {
    useUiStore.getState().applyDelta(d({ text: '只有正文' }))
    expect(useUiStore.getState().thinkings.a1).toBeUndefined()
  })

  it('reset 同时清掉本 call 的思考', () => {
    const s = useUiStore.getState()
    s.applyDelta(d({ thinking: '半截推理', text: '半截' }))
    s.applyDelta(d({ reset: true }))
    expect(useUiStore.getState().streams.a1[0]).toBe('')
    expect(useUiStore.getState().thinkings.a1[0]).toBe('')
  })

  it('done 不清缓冲——标记完结等持久化交接（票 08）', () => {
    const s = useUiStore.getState()
    s.applyDelta(d({ text: 'x' }))
    s.applyDelta(d({ agent_id: 'a2', text: 'y' }))
    s.applyDelta(d({ done: true }))
    const st = useUiStore.getState()
    // 缓冲原地保留（气泡转落位样式），交接簿记下完结水位
    expect(st.streams.a1[0]).toBe('x')
    expect(st.streamDone.a1).toBeTruthy()
    expect(st.streamDone.a2).toBeUndefined()
  })

  // network-resilience 票 02：等网旗的置位/清除语义
  it('waiting:true 帧置等网态；其后正常帧清旗', () => {
    const s = useUiStore.getState()
    s.applyDelta(d({ waiting: true, reset: true })) // 等网进入（半截文本作废同帧）
    expect(useUiStore.getState().waitingSince.a1).toBeTypeOf('number')
    s.applyDelta(d({ waiting: false }))            // 探针成功的清旗帧
    expect(useUiStore.getState().waitingSince.a1).toBeUndefined()
  })

  it('等网中正常增量帧隐式清旗；done 兜底清', () => {
    const s = useUiStore.getState()
    s.applyDelta(d({ waiting: true }))
    s.applyDelta(d({ text: '回来了' }))            // waiting:false 的文本帧
    expect(useUiStore.getState().waitingSince.a1).toBeUndefined()
    s.applyDelta(d({ waiting: true }))
    s.applyDelta(d({ done: true }))                // 挂起/叫停路径的收口帧
    expect(useUiStore.getState().waitingSince.a1).toBeUndefined()
  })

  it('重复等网帧不重置起点（计时从第一次进入起算）', () => {
    const s = useUiStore.getState()
    s.applyDelta(d({ waiting: true }))
    const first = useUiStore.getState().waitingSince.a1
    s.applyDelta(d({ waiting: true, reset: true })) // 探针半截作废帧仍带旗
    expect(useUiStore.getState().waitingSince.a1).toBe(first)
  })
})

describe('流式交接（ui-audit 票 08 / P1-7）', () => {
  beforeEach(() =>
    // Issue15: handoff starts from complete facts; the viewport can be empty.
    useUiStore.setState({ timelineCaughtUp: true, streams: {}, thinkings: {}, streamDone: {}, timeline: [], stages: [], pending: [], toasts: [] }),
  )
  afterEach(() => vi.restoreAllMocks())

  it('持久消息到达后对应 stream 清除，其余保留', async () => {
    const s = useUiStore.getState()
    s.applyDelta(d({ agent_id: 'a1', text: 'hello', thinking: '因为' }))
    s.applyDelta(d({ agent_id: 'a1', done: true }))
    s.applyDelta(d({ agent_id: 'a2', text: 'wip', thinking: '还在想' }))
    s.applyDelta(d({ agent_id: 'a2', done: true }))

    const lastId = useUiStore.getState().timelineFacts?.latest_event_id ?? 0
    vi.spyOn(api, 'timelineFacts').mockResolvedValueOnce(emptyFacts(lastId + 1, {latest_agent_messages:[{agent_id:'a1',event_id:lastId+1}]}))
    await useUiStore.getState().refreshFast()
    const st = useUiStore.getState()
    expect(st.streams.a1).toBeUndefined()   // 持久化确认 → 交接
    expect(st.thinkings.a1).toBeUndefined()
    expect(st.streamDone.a1).toBeUndefined()
    expect(st.streams.a2[0]).toBe('wip')    // 别的 agent 不受影响
    expect(st.thinkings.a2[0]).toBe('还在想')
  })

  it('同 agent 旧水位之前的消息不触发交接', async () => {
    // 水位后没有该 agent 的新消息 → 不交接（dev mock 时间线含 a1
    // 历史消息，这里钉住：历史行不算交接凭证，必须 id > 水位）
    vi.spyOn(api, 'timelineFacts').mockResolvedValue(emptyFacts())
    const s = useUiStore.getState()
    s.applyDelta(d({ agent_id: 'a1', text: 'hello' }))
    s.applyDelta(d({ agent_id: 'a1', done: true }))
    await useUiStore.getState().refreshFast()
    expect(useUiStore.getState().streams.a1[0]).toBe('hello')
    expect(useUiStore.getState().streamDone.a1).toBeTruthy()
  })

  it('超时兜底：done 超 STREAM_HANDOFF_MS 未持久化 → 清除防泄漏', async () => {
    vi.spyOn(api, 'timelineFacts').mockResolvedValue(emptyFacts()) // 永不落库的路径
    vi.useFakeTimers()
    try {
      const s = useUiStore.getState()
      s.applyDelta(d({ agent_id: 'a1', text: 'hello' }))
      s.applyDelta(d({ agent_id: 'a1', done: true }))
      vi.advanceTimersByTime(11_000) // 越过兜底阈值（turn_failed 无消息路径）
      await useUiStore.getState().refreshFast()
      const st = useUiStore.getState()
      expect(st.streams.a1).toBeUndefined()
      expect(st.streamDone.a1).toBeUndefined()
    } finally {
      vi.useRealTimers()
    }
  })
})

// 增量通道（arch-review 票 07）：timeline 走 after 游标追加，
// refresh() 是唯一的全量重置点。
const mkItem = (id: number): TimelineItem => ({
  event: {
    id, project_id: 'p1', kind: 'system', agent_id: null,
    stage_run_id: null, payload: {}, created_at: `2026-09-18T12:${String(id).padStart(2, '0')}:00Z`,
  },
  message: null,
})

// Issue15: ASC page accumulation moved into useTimelineWindow.test.tsx. Keep
// this store seam focused on complete facts and concurrent card/state freshness.
describe('refreshFast 独立完整事实（issue15）', () => {
  beforeEach(() => useUiStore.setState({ timeline: [], stages: [], pending: [] }))
  afterEach(() => vi.restoreAllMocks())

  it('首拍读取完整事实，后续不拉取或重置可见历史', async () => {
    const legacy = vi.spyOn(api, 'timeline')
    const facts = vi.spyOn(api, 'timelineFacts')
    useUiStore.setState({timeline:[mkItem(9999)]})
    await useUiStore.getState().refreshFast()
    expect(facts).toHaveBeenCalledWith({expected_project_root:'/project',watched_tool_streams:[],watched_message_ids:[]})
    expect(useUiStore.getState().timelineFacts?.latest_event_id).toBeGreaterThan(0)
    await useUiStore.getState().refreshFast()
    expect(legacy).not.toHaveBeenCalled()
    expect(useUiStore.getState().timeline.map(item=>item.event.id)).toEqual([9999])
  })

  it('重复事实幂等，较旧水位不能回退投影', async () => {
    const read=vi.spyOn(api,'timelineFacts').mockResolvedValueOnce(emptyFacts(10)).mockResolvedValueOnce(emptyFacts(10)).mockResolvedValueOnce(emptyFacts(9))
    for(let i=0;i<3;i++) await useUiStore.getState().refreshFast()
    expect(read).toHaveBeenCalledTimes(3)
    expect(useUiStore.getState().timelineFacts?.latest_event_id).toBe(10)
    expect(useUiStore.getState().timeline).toEqual([])
  })

  // Live acceptance 2026-10-01: reverse poll responses restored stale cards.
  // Window de-duplication now has a separate hook regression; this keeps the
  // independently refreshed current-state ordering requirement unchanged.
  it.each([false, true])('并发刷新乱序=%s 时不回退待决/阶段快照', async reverse => {
    const original = await api.stageStatus()
    const newer = original.map((row):typeof row=>({...row,state:'done'}))
    let first!:(rows:typeof original)=>void
    let second!:(rows:typeof original)=>void
    vi.spyOn(api,'stageStatus').mockImplementationOnce(()=>new Promise(yes=>{first=yes})).mockImplementationOnce(()=>new Promise(yes=>{second=yes}))
    const a=useUiStore.getState().refreshFast(),b=useUiStore.getState().refreshFast()
    if(reverse){second(newer);await b;first(original);await a}
    else {first(original);await a;second(newer);await b}
    expect(useUiStore.getState().stages).toEqual(newer)
  })

  it('beginProjectSwitch同步清窗口，普通refresh保留当前阅读窗口', async()=>{
    useUiStore.setState({timeline:[mkItem(9999)]})
    await useUiStore.getState().refresh()
    expect(useUiStore.getState().timeline[0].event.id).toBe(9999)
    const epoch=useUiStore.getState().projectEpoch
    useUiStore.getState().beginProjectSwitch()
    expect(useUiStore.getState().projectEpoch).toBe(epoch+1)
    expect(useUiStore.getState().timeline).toEqual([])
    expect(useUiStore.getState().projectRoot).toBeNull()
  })
})

describe('invalidate 失效标签（arch-review 票 07）', () => {
  beforeEach(() => useUiStore.setState({ timeline: [], stages: [], pending: [], avatarHashes: {}, avatars: {} }))
  afterEach(() => vi.restoreAllMocks())

  it('refreshFast 稳态只打状态与完整事实，另问开场草案还在不在', async () => {
    // Issue15: facts replaces timeline polling; drafts remain an independent read.
    // 原先这里钉死 3 个端点；多出来的是 intakeDraftPending，慢切片仍然不打。
    const spies = {
      stageStatus: vi.spyOn(api, 'stageStatus'),
      pendingQuestions: vi.spyOn(api, 'pendingQuestions'),
      timelineFacts: vi.spyOn(api, 'timelineFacts'),
      intakeDraftPending: vi.spyOn(api, 'intakeDraftPending'),
      usage: vi.spyOn(api, 'usage'),
      artifacts: vi.spyOn(api, 'artifacts'),
      team: vi.spyOn(api, 'team'),
      autonomy: vi.spyOn(api, 'autonomy'),
      projectInfo: vi.spyOn(api, 'projectInfo'),
    }
    await useUiStore.getState().refreshFast()
    expect(spies.stageStatus).toHaveBeenCalled()
    expect(spies.pendingQuestions).toHaveBeenCalled()
    expect(spies.timelineFacts).toHaveBeenCalled()
    expect(spies.intakeDraftPending).toHaveBeenCalled()
    for (const k of ['usage', 'artifacts', 'team', 'autonomy', 'projectInfo'] as const) {
      expect(spies[k], k).not.toHaveBeenCalled()
    }
  })

  it('invalidate() 无参 = 全切片；带标签只拉对应域', async () => {
    const spies = {
      usage: vi.spyOn(api, 'usage'),
      artifacts: vi.spyOn(api, 'artifacts'),
      team: vi.spyOn(api, 'team'),
      autonomy: vi.spyOn(api, 'autonomy'),
      projectInfo: vi.spyOn(api, 'projectInfo'),
    }
    await useUiStore.getState().invalidate()
    for (const spy of Object.values(spies)) expect(spy).toHaveBeenCalled()

    vi.clearAllMocks()
    await useUiStore.getState().invalidate('usage')
    expect(spies.usage).toHaveBeenCalled()
    for (const k of ['artifacts', 'team', 'autonomy', 'projectInfo'] as const) {
      expect(spies[k], k).not.toHaveBeenCalled()
    }
  })

  it('invalidate 同时补快通道一拍（写后 pending/stages 立即一致）', async () => {
    const spies = {
      stageStatus: vi.spyOn(api, 'stageStatus'),
      pendingQuestions: vi.spyOn(api, 'pendingQuestions'),
      timelineFacts: vi.spyOn(api, 'timelineFacts'),
    }
    await useUiStore.getState().invalidate('usage')
    for (const spy of Object.values(spies)) expect(spy).toHaveBeenCalled()
  })
})

describe('错误出口（ui-audit 票 04 / P1-6）', () => {
  beforeEach(() =>
    useUiStore.setState({ toasts: [], timeline: [], stages: [], pending: [], avatarHashes: {}, avatars: {} }),
  )
  afterEach(() => vi.restoreAllMocks())

  it('refreshSlow 单切片失败不拖垮其余切片 + 一次提示', async () => {
    vi.spyOn(api, 'usage').mockRejectedValueOnce(new Error('usage down'))
    await useUiStore.getState().refreshSlow()
    const s = useUiStore.getState()
    expect(s.artifacts.length).toBeGreaterThan(0) // 其余切片照常落地
    expect(s.team.length).toBeGreaterThan(0)
    expect(s.toasts.filter((t) => t.tone === 'err')).toHaveLength(1) // 一次聚合提示
  })

  it('projectInfo 失败不再把 mode/packName 重置回默认（旧 bug 回归）', async () => {
    useUiStore.setState({ mode: 'fastpath', packName: 'X', fastRole: 'r' })
    vi.spyOn(api, 'projectInfo').mockRejectedValueOnce(new Error('info down'))
    await useUiStore.getState().refreshSlow(['info'])
    const s = useUiStore.getState()
    expect(s.mode).toBe('fastpath')
    expect(s.packName).toBe('X')
    expect(s.toasts.some((t) => t.tone === 'err')).toBe(true)
  })

  it('refreshFast 连续失败第 3 拍才 toast 一次，恢复后复位', async () => {
    const spy = vi.spyOn(api, 'stageStatus').mockRejectedValue(new Error('net down'))
    const errToasts = () => useUiStore.getState().toasts.filter((t) => t.tone === 'err').length
    await useUiStore.getState().refreshFast()
    await useUiStore.getState().refreshFast()
    expect(errToasts()).toBe(0) // 前两次静默——轮询抖动不打扰
    await useUiStore.getState().refreshFast()
    expect(errToasts()).toBe(1) // 第三次连续失败提示一次
    await useUiStore.getState().refreshFast()
    expect(errToasts()).toBe(1) // 不刷屏

    spy.mockResolvedValue([] as never)
    await useUiStore.getState().refreshFast() // 恢复 → 计数复位
    spy.mockRejectedValue(new Error('net down'))
    await useUiStore.getState().refreshFast()
    await useUiStore.getState().refreshFast()
    expect(errToasts()).toBe(1) // 重新计满 3 才再提示
    await useUiStore.getState().refreshFast()
    expect(errToasts()).toBe(2)
  })
})

describe('代际守卫（ui-audit 票 06 / P2-9）', () => {
  beforeEach(() => useUiStore.setState({ toasts: [], timeline: [], stages: [], pending: [] }))
  afterEach(() => vi.restoreAllMocks())

  it('refreshFast 在飞期间调 refresh()：旧facts落地被丢弃', async () => {
    let resolveStale!:(value:TimelineFacts)=>void
    vi.spyOn(api,'timelineFacts').mockImplementationOnce(()=>new Promise(yes=>{resolveStale=yes}))
    const stale=useUiStore.getState().refreshFast()
    await useUiStore.getState().refresh()
    const baseline=useUiStore.getState().timelineFacts
    resolveStale(emptyFacts(99999));await stale
    expect(useUiStore.getState().timelineFacts).toBe(baseline)
  })

  it('refreshSlow 在飞期间 refresh()：旧切片不覆盖新状态', async () => {
    let resolveStale!: (v: unknown) => void
    const stalePromise = new Promise((r) => { resolveStale = r })
    vi.spyOn(api, 'team').mockImplementationOnce(() => stalePromise as Promise<never>)
    useUiStore.setState({ team: [] })

    const staleCall = useUiStore.getState().refreshSlow(['team'])
    await useUiStore.getState().refresh() // 代际前移
    const newTeamLen = useUiStore.getState().team.length

    resolveStale([{ id: 'ghost', project_id: 'p0', role: '旧角色', status: 'active', avatar_hash: null, model_slot: null }])
    await staleCall
    expect(useUiStore.getState().team.some((m) => m.id === 'ghost')).toBe(false)
    expect(useUiStore.getState().team.length).toBe(newTeamLen)
  })
})

describe('avatar 哈希条件拉取（arch-review 票 07）', () => {
  beforeEach(() => useUiStore.setState({ avatarHashes: {}, avatars: {} }))
  afterEach(() => vi.restoreAllMocks())

  it('哈希不变不拉；变了才拉；拉失败记 null 下轮重试', async () => {
    const spy = vi.spyOn(api, 'agentAvatar')
    await useUiStore.getState().invalidate('team')
    // mock 只有 a1 有头像 → 恰好 1 次拉取
    expect(spy).toHaveBeenCalledTimes(1)
    expect(spy).toHaveBeenCalledWith('a1')
    expect(useUiStore.getState().avatars.a1).toBeTruthy()

    spy.mockClear()
    await useUiStore.getState().invalidate('team')
    expect(spy).not.toHaveBeenCalled() // 哈希未变 → 零拉取

    // 给 a2 设头像 → team 行哈希变化 → 只拉 a2
    await api.setAgentAvatar('a2', 'data:image/png;base64,AAAA')
    await useUiStore.getState().invalidate('team')
    expect(spy).toHaveBeenCalledTimes(1)
    expect(spy).toHaveBeenCalledWith('a2')
    expect(useUiStore.getState().avatars.a2).toBe('data:image/png;base64,AAAA')
  })
})

describe('值守循环（ui-audit 票 16 / 方向卡 1）', () => {
  beforeEach(() =>
    useUiStore.setState({ away: false, toasts: [], timeline: [], stages: [], pending: [] }),
  )
  afterEach(() => vi.restoreAllMocks())

  it('markAway 调 owner_away 并置位；重复调用幂等', async () => {
    const spy = vi.spyOn(api, 'ownerAway').mockResolvedValue(undefined)
    await useUiStore.getState().markAway()
    expect(spy).toHaveBeenCalledTimes(1)
    expect(useUiStore.getState().away).toBe(true)
    await useUiStore.getState().markAway()
    expect(spy).toHaveBeenCalledTimes(1)
  })

  it('markBack 调 owner_back、复位并 refreshFast 拉摘要行；失败走 toast', async () => {
    useUiStore.setState({ away: true })
    const back = vi.spyOn(api, 'ownerBack').mockResolvedValue({} as Awaited<ReturnType<typeof api.ownerBack>>)
    const fast = vi.spyOn(useUiStore.getState(), 'refreshFast').mockResolvedValue()
    await useUiStore.getState().markBack()
    expect(back).toHaveBeenCalledTimes(1)
    expect(fast).toHaveBeenCalledTimes(1)
    expect(useUiStore.getState().away).toBe(false)

    useUiStore.setState({ away: true })
    back.mockRejectedValue(new Error('io down'))
    await useUiStore.getState().markBack()
    expect(useUiStore.getState().away).toBe(true) // 失败不复位
    expect(useUiStore.getState().toasts.length).toBe(1)
  })
})

describe('夜航主题（票 21 / 方向卡 6）', () => {
  it('setThemePref("night") 即时生效且持久化；重启经 localStorage 保持', () => {
    useUiStore.getState().setThemePref('night')
    expect(document.documentElement.dataset.theme).toBe('night')
    expect(localStorage.getItem('hexagon.theme')).toBe('night')
    useUiStore.getState().setThemePref('dark')
    expect(document.documentElement.dataset.theme).toBe('dark')
  })
})

// Issue15: history pages no longer authorize live-state inference. Current
// facts are available independently and must not clear still-streaming deltas.
it('partial history does not delay current facts or clear current deltas', async()=>{
  vi.restoreAllMocks()
  useUiStore.setState({timeline:[mkItem(1)],timelineCaughtUp:false,streams:{},thinkings:{},streamDone:{}})
  vi.spyOn(api,'timelineFacts').mockResolvedValue(emptyFacts(501))
  useUiStore.getState().applyDelta(d({text:'real current output'}))
  await originalRefreshFast()
  expect(useUiStore.getState().timelineFacts?.latest_event_id).toBe(501)
  expect(useUiStore.getState().timeline.map(item=>item.event.id)).toEqual([1])
  expect(useUiStore.getState().streams.a1[0]).toBe('real current output')
})

it('completed streams survive historical receipts until the first complete facts baseline',async()=>{
  vi.restoreAllMocks()
  useUiStore.setState({timeline:[mkItem(1000)],timelineFacts:null,streams:{},thinkings:{},streamDone:{}})
  const read=vi.spyOn(api,'timelineFacts')
  vi.useFakeTimers()
  try {
    useUiStore.getState().applyDelta(d({text:'real completed output'}))
    useUiStore.getState().applyDelta(d({done:true}))
    read.mockResolvedValue(emptyFacts(1500,{latest_agent_messages:[{agent_id:'a1',event_id:1001}]}))
    vi.advanceTimersByTime(20_000)
    await originalRefreshFast()
    expect(useUiStore.getState().streams.a1[0]).toBe('real completed output')
    await originalRefreshFast()
    expect(useUiStore.getState().streams.a1[0]).toBe('real completed output')
    vi.advanceTimersByTime(11_000)
    await originalRefreshFast()
    expect(useUiStore.getState().streams.a1).toBeUndefined()
  } finally {read.mockRestore();vi.useRealTimers()}
})

// ui-redesign 票 02（ADR 0088）：右栏撤掉，⌘B 改开关左侧栏。侧栏宽度与收起存 `hexagon.layout.side`，
// 旧右栏开关记忆 `hexagon.rail` 在 store 初始化时迁移一次后删除。
describe('侧栏布局切片（票 02）', () => {
  afterEach(() => {
    localStorage.removeItem('hexagon.layout.side')
    localStorage.removeItem('hexagon.rail')
    vi.resetModules()
  })

  it('初始化时把旧 hexagon.rail=0 迁成侧栏收起，并删除旧键', async () => {
    localStorage.removeItem('hexagon.layout.side')
    localStorage.setItem('hexagon.rail', '0')
    vi.resetModules()
    const { useUiStore: fresh } = await import('./store')
    expect(fresh.getState().sideLayout).toEqual({ width: 252, collapsed: true })
    expect(localStorage.getItem('hexagon.rail')).toBeNull()
    expect(JSON.parse(localStorage.getItem('hexagon.layout.side')!)).toEqual({ width: 252, collapsed: true })
  })

  it('toggleSidebar 与 setSideLayout 持久化到新键', () => {
    const s = useUiStore.getState()
    s.setSideLayout({ width: 300, collapsed: false })
    s.toggleSidebar()
    expect(useUiStore.getState().sideLayout).toEqual({ width: 300, collapsed: true })
    expect(JSON.parse(localStorage.getItem('hexagon.layout.side')!)).toEqual({ width: 300, collapsed: true })
    useUiStore.getState().toggleSidebar()
    expect(useUiStore.getState().sideLayout.collapsed).toBe(false)
  })

  // 票 03（ADR 0088）：画布占位撤掉，文件树在画布「项目文件」页签里（canvas#file）。
  it('文件树快捷键打开画布的项目文件页签，不再写旧键', () => {
    useUiStore.setState({ canvasOpen: false, tabs: [], activeTab: null })
    useUiStore.getState().requestFileTree('refresh')
    expect(useUiStore.getState().canvasOpen).toBe(true)
    expect(useUiStore.getState().activeTab).toBe('files')
    expect(localStorage.getItem('hexagon.rail')).toBeNull()
  })
})

// ui-redesign 票 03（ADR 0088 / 0090；interaction §1 §3 §6 §12，components B7）。
describe('画布与主区视图切片（票 03）', () => {
  const art = { id: 'art:a.md', kind: 'artifact' as const, title: 'a.md', path: 'a.md' }
  const agent = { id: 'agent:a1', kind: 'agent' as const, title: 'QA', agentId: 'a1' }
  beforeEach(() => {
    localStorage.removeItem('hexagon.layout.canvas')
    useUiStore.setState({ tabs: [], activeTab: null, canvasOpen: false, canvasLayout: { width: null, full: false }, usageView: false, focusSnapshot: null,
      sideLayout: { width: 252, collapsed: false } })
  })

  it('openTab 按 id 去重、打开画布并切回对话视图；时间线不是页签', () => {
    const s = useUiStore.getState()
    s.openUsageDetail()
    s.openTab(art)
    s.openTab(agent)
    s.openTab(art)
    const st = useUiStore.getState()
    expect(st.tabs.map((t) => t.id)).toEqual(['art:a.md', 'agent:a1'])
    expect(st.activeTab).toBe('art:a.md')
    expect(st.canvasOpen).toBe(true)
    expect(st.usageView).toBe(false)
    expect(st.tabs.some((t) => (t.kind as string) === 'timeline')).toBe(false)
  })

  it('关掉最后一个页签时画布关闭', () => {
    const s = useUiStore.getState()
    s.openTab(art)
    s.openTab(agent)
    s.closeTab('agent:a1')
    expect(useUiStore.getState().activeTab).toBe('art:a.md')
    useUiStore.getState().closeTab('art:a.md')
    expect(useUiStore.getState().canvasOpen).toBe(false)
    expect(useUiStore.getState().activeTab).toBeNull()
  })

  it('全宽 ↔ 并排写入 hexagon.layout.canvas；宽度一并持久化', () => {
    const s = useUiStore.getState()
    s.openTab(art)
    s.toggleCanvasFull()
    expect(useUiStore.getState().canvasLayout.full).toBe(true)
    useUiStore.getState().setCanvasLayout({ width: 500, full: true })
    expect(JSON.parse(localStorage.getItem('hexagon.layout.canvas')!)).toEqual({ width: 500, full: true })
    useUiStore.getState().showConversation()
    expect(useUiStore.getState().canvasLayout).toEqual({ width: 500, full: false })
    expect(useUiStore.getState().canvasOpen).toBe(true)
  })

  it('侧栏「项目文件」以全宽打开，「产物」并排', () => {
    useUiStore.getState().openCanvas('files')
    expect(useUiStore.getState()).toMatchObject({ canvasOpen: true, activeTab: 'files', canvasLayout: { full: true } })
    useUiStore.getState().showConversation()
    useUiStore.getState().openCanvas('artifacts')
    expect(useUiStore.getState()).toMatchObject({ activeTab: 'artifacts', canvasLayout: { full: false } })
  })

  it('⌥⌘B：无页签也能打开（空态）；用量详情盖着时先回对话再显示画布', () => {
    useUiStore.getState().toggleCanvas()
    expect(useUiStore.getState().canvasOpen).toBe(true)
    useUiStore.getState().openUsageDetail()
    useUiStore.getState().toggleCanvas()
    expect(useUiStore.getState()).toMatchObject({ canvasOpen: true, usageView: false })
    useUiStore.getState().toggleCanvas()
    expect(useUiStore.getState().canvasOpen).toBe(false)
  })

  it('用量详情占满主区，返回对话', () => {
    useUiStore.getState().openUsageDetail()
    expect(useUiStore.getState().usageView).toBe(true)
    useUiStore.getState().showConversation()
    expect(useUiStore.getState().usageView).toBe(false)
  })

  it('专注模式：隐藏侧栏、关画布；再按恢复原布局；不写布局记忆', () => {
    const s = useUiStore.getState()
    s.openTab(art)
    s.setSideLayout({ width: 300, collapsed: false })
    const before = localStorage.getItem('hexagon.layout.side')
    useUiStore.getState().toggleFocusMode()
    expect(useUiStore.getState().focusSnapshot).not.toBeNull()
    expect(useUiStore.getState().canvasOpen).toBe(false)
    expect(localStorage.getItem('hexagon.layout.side')).toBe(before)
    useUiStore.getState().toggleFocusMode()
    expect(useUiStore.getState()).toMatchObject({ focusSnapshot: null, canvasOpen: true, activeTab: 'art:a.md', sideLayout: { width: 300, collapsed: false } })
  })

  it('换项目清空画布页签与主区视图', () => {
    useUiStore.getState().openTab(art)
    useUiStore.getState().openUsageDetail()
    useUiStore.getState().beginProjectSwitch()
    expect(useUiStore.getState()).toMatchObject({ tabs: [], activeTab: null, canvasOpen: false, usageView: false })
  })
})

it('keeps simultaneous turns, their retry reset, wait flags and terminal receipts independent', async () => {
  useUiStore.setState({streams:{},thinkings:{},plans:{},streamDone:{},waitingSince:{}})
  const apply=useUiStore.getState().applyDelta
  apply(d({root_turn_id:1,turn_id:2,envelope_id:3,attempt_id:'request1',text:'first'}))
  apply(d({root_turn_id:1,turn_id:4,envelope_id:5,attempt_id:'request2',text:'other'}))
  apply(d({root_turn_id:1,turn_id:2,envelope_id:3,attempt_id:'request1',waiting:true,reset:true}))
  apply(d({root_turn_id:1,turn_id:4,done:true}))
  const first=JSON.stringify(['a1',2]),other=JSON.stringify(['a1',4])
  expect(useUiStore.getState().streams[first][0]).toBe('')
  expect(useUiStore.getState().streams[other][0]).toBe('other')
  expect(useUiStore.getState().waitingSince[first]).toBeDefined()
  expect(useUiStore.getState().streamDone[first]).toBeUndefined()
  expect(useUiStore.getState().streamDone[other]).toBeDefined()
  vi.spyOn(api,'timelineFacts').mockResolvedValue(emptyFacts(12,{latest_agent_messages:[{agent_id:'a1',event_id:11,turn_id:2}]}))
  await useUiStore.getState().refreshFacts()
  expect(useUiStore.getState().streams[other][0]).toBe('other')
  useUiStore.getState().beginProjectSwitch()
  expect(useUiStore.getState().streams).toEqual({})
  expect(useUiStore.getState().waitingSince).toEqual({})
})
