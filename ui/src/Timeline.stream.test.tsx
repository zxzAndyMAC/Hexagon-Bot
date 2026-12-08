import type { ReactNode } from 'react'
import { beforeEach, describe, expect, it } from 'vitest'
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import i18n from './i18n'
import { EventRow, LiveReply, StatusLine, ThinkingRow } from './components/Timeline'
import { TooltipProvider } from './components/ui/tooltip'
import { useUiStore } from './store'
import type { TurnDelta } from './api'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

async function render(node: ReactNode) {
  const el = document.createElement('div')
  document.body.appendChild(el)
  const root = createRoot(el)
  await act(async () => { root.render(node) })
  await act(async () => {})
  return { el, root }
}

const delta = (over: Partial<TurnDelta>): TurnDelta => ({
  agent_id: 'a1',
  stage_run_id: null,
  call: 0,
  reset: false,
  waiting: false,
  done: false,
  text: '',
  thinking: '',
  ...over,
})

function Probe() {
  const text = useUiStore((s) => s.streams.a1?.[0] ?? '')
  const thinking = useUiStore((s) => s.thinkings.a1?.[0] ?? '')
  const done = useUiStore((s) => s.streamDone.a1)
  if (!text && !thinking) return null
  return <LiveReply role="后端开发" text={text} thinking={thinking} generating={!done} />
}

describe('时间线增量与思考（hands-free 票 06）', () => {
  beforeEach(async () => {
    await i18n.changeLanguage('zh-CN')
    useUiStore.setState({
      // Fixture represents a fully loaded history; partial hydration is tested separately.
      timelineCaughtUp: true,
      streams: {}, thinkings: {}, plans: {}, streamDone: {}, timeline: [],
      stages: [], team: [], pending: [],
    })
  })

  it('增量到达就追加在同一条进行中的回复上，不另起多条', async () => {
    const { el, root } = await render(<Probe />)
    expect(el.querySelector('[data-live-reply]')).toBeNull()
    await act(async () => { useUiStore.getState().applyDelta(delta({ text: '你' })) })
    expect(el.querySelectorAll('[data-live-reply]')).toHaveLength(1)
    expect(el.textContent).toContain('你')
    expect(el.querySelector('[data-generating]')).toBeTruthy()
    await act(async () => { useUiStore.getState().applyDelta(delta({ text: '好' })) })
    expect(el.querySelectorAll('[data-live-reply]')).toHaveLength(1)
    expect(el.textContent).toContain('你好')
    expect(el.textContent).not.toContain('你好好')
    root.unmount()
  })

  it('票 06：生成中正文挂 live 面（caret/浮入），收束后摘掉', async () => {
    const { el, root } = await render(<Probe />)
    await act(async () => { useUiStore.getState().applyDelta(delta({ text: '在写' })) })
    expect(el.querySelector('.msg-body.live')).not.toBeNull()
    await act(async () => {
      useUiStore.getState().applyDelta(delta({ text: '', done: true }))
    })
    expect(el.querySelector('.msg-body.live')).toBeNull()
    expect(el.querySelector('.msg-body')).not.toBeNull()
    root.unmount()
  })

  // 2026-10-01 用户验收：一行72字省略无法跟随思考，改为进行中展开、完成收拢。
  it('思考进行中展示全文，完成后收拢，仍可手动展开查看', async () => {
    const full = `${'推'.repeat(100)}\n最新的推理尾部`
    const { el, root } = await render(<ThinkingRow text={full} live />)
    const row = el.querySelector('[data-thinking]')!
    expect(row.getAttribute('data-open')).toBe('1')
    expect(row.textContent).toContain('最新的推理尾部')
    const header = row.querySelector('button')!
    expect(header.getAttribute('aria-expanded')).toBe('true')
    expect(header.textContent).not.toContain('推推')
    await act(async () => { root.render(<ThinkingRow text={full} live={false} />) })
    expect(row.getAttribute('data-open')).toBe('0')
    expect(row.textContent).not.toContain('最新的推理尾部')
    await act(async () => { header.click() })
    expect(row.textContent).toContain('最新的推理尾部')
    root.unmount()
  })

  it('计划增量不混入正式回复，计划标题与 Markdown 可展开', async () => {
    useUiStore.getState().applyDelta(delta({ plan: '# 先确认\n\n- **检查**需求' }))
    expect(useUiStore.getState().streams.a1?.[0]).toBe('')
    expect(useUiStore.getState().plans.a1).toContain('检查')
    const { el, root } = await render(<ThinkingRow plan live text={useUiStore.getState().plans.a1} />)
    expect(el.querySelector('h1')?.textContent).toBe('先确认')
    expect(el.querySelector('li strong')?.textContent).toBe('检查')
    expect(el.textContent).toContain('规划中')
    await act(async () => { root.render(<ThinkingRow plan text={useUiStore.getState().plans.a1} />) })
    expect(el.textContent).toBe('执行计划')
    await act(async () => { (el.querySelector('button') as HTMLButtonElement).click() })
    expect(el.querySelector('li strong')?.textContent).toBe('检查')
    root.unmount()
  })

  it('手动收起思考后新增内容不强行展开', async () => {
    const { el, root } = await render(<ThinkingRow text="开始推理" live />)
    const header = el.querySelector('[data-thinking] button') as HTMLButtonElement
    await act(async () => { header.click() })
    await act(async () => { root.render(<ThinkingRow text="开始推理，后续思路" live />) })
    expect(header.getAttribute('aria-expanded')).toBe('false')
    expect(el.textContent).not.toContain('后续思路')
    root.unmount()
  })

  // beautiful-ui 票 03：live 态 shimmer+走秒；落定翻「Thought for Ns」；历史态回退原标签。
  it('思考计时：live 走秒，落定显示用时，无 live 不回填假时长', async () => {
    function Probe({ live }: { live?: boolean }) {
      return <ThinkingRow text="想了一下" live={live} />
    }
    const { el, root } = await render(<Probe live />)
    const row = el.querySelector('[data-thinking]')!
    expect(row.textContent).toContain('思考')
    expect(row.querySelector('.shimmer-text')).not.toBeNull()
    // 落定：live→false 冻结成「思考用时 Ns」
    await act(async () => { root.render(<Probe live={false} />) })
    await act(async () => {})
    expect(row.textContent).toContain('思考用时')
    expect(row.querySelector('.shimmer-text')).toBeNull()
    root.unmount()
    // 历史消息（无 live）：只有标签，没有计时
    const hist = await render(<ThinkingRow text="旧思考" />)
    expect(hist.el.textContent).toContain('思考')
    expect(hist.el.textContent).not.toContain('思考用时')
    hist.root.unmount()
  })

  it('没有思考文本时不出现思考区', async () => {
    const { el, root } = await render(
      <LiveReply role="后端开发" text="只有正文" thinking="" generating />,
    )
    expect(el.querySelector('[data-thinking]')).toBeNull()
    expect(el.textContent).toContain('只有正文')
    expect(el.querySelector('[data-generating]')).toBeTruthy()
    root.unmount()
    const blank = await render(<ThinkingRow text="   " />)
    expect(blank.el.querySelector('[data-thinking]')).toBeNull()
    blank.root.unmount()
  })

  it('状态行显示阶段、角色和工具，不采用模型计划里的名字', async () => {
    useUiStore.setState({
      stages: [
        { run_id: 'r1', stage: '规格', seq: 1, state: 'done' },
        { run_id: 'r2', stage: '实现', seq: 2, state: 'active' },
      ],
      team: [{ id: 'a1', role: '后端开发', model_slot: null, status: 'active', avatar_hash: null, avatar_override: false, model: null, duty: null, superior: null }],
      streams: { a1: { 1: '写' } },
      thinkings: {},
      streamDone: {},
      timeline: [{
        event: {
          id: 1, project_id: 'p1', kind: 'turn_started', agent_id: 'a1',
          stage_run_id: null, payload: {}, created_at: '',
        },
        message: null,
      }, {
        event: {
          id: 2, project_id: 'p1', kind: 'agent_message', agent_id: 'a1',
          stage_run_id: null, payload: {}, created_at: '',
        },
        message: {
          id: 2, author: 'a1', tokens: [], attachments: [], element_refs: [], model: null, created_at: '', thinking: '',
          body: '计划：阶段是发布，下一步用 fs_write',
        },
      }, {
        event: {
          id: 3, project_id: 'p1', kind: 'tool_called', agent_id: 'a1',
          stage_run_id: null, payload: { tool: 'fs_read' }, created_at: '',
        },
        message: null,
      }],
    })
    const { el, root } = await render(<StatusLine />)
    const line = el.querySelector('[data-status-line]')!
    expect(line.textContent).toContain('阶段 实现')
    expect(line.textContent).toContain('后端开发')
    expect(line.textContent).toContain('fs_read')
    expect(line.textContent).not.toContain('fs_write')
    expect(line.textContent).not.toContain('发布')
    root.unmount()
  })

  it('什么都没在跑时不画状态行', async () => {
    const { el, root } = await render(<StatusLine />)
    expect(el.querySelector('[data-status-line]')).toBeNull()
    root.unmount()
  })

  it('R04 renders stored sources after the actual answer and exposes only HTTP(S) anchors', async () => {
    const row = await render(<TooltipProvider><EventRow item={{
      event: { id: 7, project_id: 'p1', kind: 'agent_message', agent_id: 'a1', stage_run_id: null, payload: {}, created_at: '' },
      message: { id: 3, author: 'a1', body: '合成回答', tokens: [], attachments: [], element_refs: [], thinking: '', model: null, created_at: '',
        sources: [
          { block_index: 2, title: null, url: 'https://source.example.test/a', unmapped: false },
          { block_index: 3, title: 'Blocked', url: 'javascript:alert(1)', unmapped: false },
          { block_index: 3, title: null, url: 'file:///private', unmapped: false },
          { block_index: 5, title: 'Second', url: 'http://source.example.test/b', unmapped: false },
        ] },
    }} /></TooltipProvider>)
    const list = row.el.querySelector('ul[aria-label="搜索来源"]')!
    expect(row.el.querySelector('.msg-body')!.compareDocumentPosition(list) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect([...list.querySelectorAll('a')].map(a => a.textContent)).toEqual(['https://source.example.test/a', 'Second'])
    expect(list.querySelectorAll('a[rel~="noreferrer"]')).toHaveLength(2)
    expect(list.textContent).toContain('无法映射来源')
    expect(list.querySelectorAll('img, iframe')).toHaveLength(0)
    await act(async () => row.root.unmount())
  })

  // gap B2（ui-redesign 2026-10-15）：消息头显示模型名（原先团队行只有槽位 id，头行不显示模型）
  it('消息头与进行中回复的头行显示成员当前模型', async () => {
    useUiStore.setState({
      team: [{ id: 'a1', role: '后端开发', model_slot: 'code', status: 'active', avatar_hash: null, avatar_override: false, model: 'DeepSeek V4', duty: null, superior: null }],
    })
    const item = {
      event: { id: 9, project_id: 'p1', kind: 'agent_message', agent_id: 'a1', stage_run_id: null, payload: {}, created_at: '' },
      message: { id: 9, author: 'a1', tokens: [], attachments: [], element_refs: [], model: null, created_at: '', thinking: '', body: '好了' },
    } as const
    const row = await render(<TooltipProvider><EventRow item={item as never} /></TooltipProvider>)
    expect(row.el.querySelector('.tl-who')?.textContent).toContain('DeepSeek V4')
    // gap B9：消息没有记录模型（旧消息）→ 回退当前模型并标「当前」（B2 时不标，当它是当时的模型）
    expect(row.el.querySelector('[data-msg-model="current"]')?.textContent).toBe('DeepSeek V4（当前）')
    row.root.unmount()
    const live = await render(<LiveReply role="后端开发" model="DeepSeek V4" text="写" thinking="" generating />)
    expect(live.el.querySelector('[data-who-model]')?.textContent).toBe('DeepSeek V4')
    live.root.unmount()
    const none = await render(<LiveReply role="后端开发" model={null} text="写" thinking="" generating />)
    expect(none.el.querySelector('[data-who-model]')).toBeNull()
    none.root.unmount()
  })

  // gap B9（ui-redesign 2026-10-15）：消息头显示发这条消息时实际用的模型，不随成员换模型改写
  it('消息记录了模型时显示记录的模型，不显示成员当前模型', async () => {
    useUiStore.setState({
      team: [{ id: 'a1', role: '后端开发', model_slot: 'code', status: 'active', avatar_hash: null, avatar_override: false, model: 'DeepSeek V4', duty: null, superior: null }],
    })
    const item = {
      event: { id: 9, project_id: 'p1', kind: 'agent_message', agent_id: 'a1', stage_run_id: null, payload: {}, created_at: '' },
      message: { id: 9, author: 'a1', tokens: [], attachments: [], element_refs: [], model: 'claude-opus-5-5', created_at: '', thinking: '', body: '好了' },
    } as const
    const row = await render(<TooltipProvider><EventRow item={item as never} /></TooltipProvider>)
    expect(row.el.querySelector('[data-msg-model="recorded"]')?.textContent).toBe('claude-opus-5-5')
    expect(row.el.querySelector('.tl-who')?.textContent).not.toContain('DeepSeek V4')
    row.root.unmount()
    // gap B11：记录的 id 在服务商目录里有展示名 → 头行显示展示名，悬停给原 id
    useUiStore.setState({
      providers: {
        providers: [{ id: 'anthropic', name: 'Anthropic', kind: 'anthropic', base_url: '', key_set: true, enabled: true,
          models: [{ id: 'claude-opus-5-5', name: 'Claude Opus 5.5', group: null, caps: [], context_window: null, max_output: null }] }],
        slots: {},
      },
    })
    const named = await render(<TooltipProvider><EventRow item={item as never} /></TooltipProvider>)
    const label = named.el.querySelector('[data-msg-model="recorded"]')
    expect(label?.textContent).toBe('Claude Opus 5.5')
    expect(label?.getAttribute('title')).toBe('claude-opus-5-5')
    named.root.unmount()
    useUiStore.setState({ providers: null })
  })
})
