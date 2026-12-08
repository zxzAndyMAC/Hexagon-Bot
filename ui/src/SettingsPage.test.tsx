import { describe, expect, it, beforeEach, vi, afterEach } from 'vitest'
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import './i18n'
import { SettingsPage } from './components/SettingsPage'
import { api, type DiagRecord } from './api'
import { useUiStore } from './store'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

async function render(node: React.ReactNode) {
  const el = document.createElement('div')
  document.body.appendChild(el)
  const root = createRoot(el)
  await act(async () => { root.render(node) })
  return { el, root }
}

// 启动页「设置」入口无项目上下文——六个项目作用域分区不发必败 IPC
//（with_conn → "no project open" → internal toast；本次回归的原始事故）。
describe('SettingsPage projectless 门（收口回归）', () => {
  beforeEach(() => {
    vi.spyOn(api, 'logEnabled').mockResolvedValue(true)
  })
  afterEach(() => vi.restoreAllMocks())

  const clickNav = async (el: HTMLElement, label: string) => {
    const btn = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === label)!
    await act(async () => { btn.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
  }

  it('projectless：项目态分区渲染提示且零 IPC；团队=模板库照常可用', async () => {
    const team = vi.spyOn(api, 'team')
    const rules = vi.spyOn(api, 'permissionRules')
    const skills = vi.spyOn(api, 'listSkills')
    const mcp = vi.spyOn(api, 'mcpConfiguration')
    const reviewer = vi.spyOn(api, 'reviewerMode')
    const usage = vi.spyOn(api, 'usage')
    const tpls = vi.spyOn(api, 'listRoleTemplates').mockResolvedValue([
      { def: { name: '产品策划', duty: '需求', reviewer: null, model_slot: 'chat', globs: [], skills: [] }, origin: 'builtin' },
      { def: { name: '插画师', duty: '出图', reviewer: null, model_slot: 'chat', globs: [], skills: [] }, origin: 'custom' },
    ])
    vi.spyOn(api, 'listProviders').mockResolvedValue({ providers: [], slots: {} })
    skills.mockResolvedValue([
      { name: 'spec-writing', description: '规格书写规范', origin: 'builtin', enabled: true },
      { name: 'my-lint', description: '自建', origin: 'global', enabled: false },
    ])
    // 票 05：MCP 全局清单无项目可列；实况（mcpServices）仍项目态不该被调
    const mcpEntries = vi.spyOn(api, 'mcpEntries').mockResolvedValue([
      { name: 'termius', command: 'ssh-mcp', args: [], env: {}, cwd: null, disabled: false, transport: 'stdio', url: null, headers: {}, origin: 'global' },
    ])
    const { el, root } = await render(<SettingsPage onBack={() => {}} projectless />)
    // 团队分区不再是项目态——模板库（内置∪自定义）在无项目时列出
    await clickNav(el, 'Team')
    expect(el.textContent).toContain('产品策划')
    expect(el.textContent).toContain('插画师')
    expect(el.textContent).not.toContain('needs an open project')
    expect(tpls).toHaveBeenCalled()
    // 技能分区同理——全局层直接可用（ADR 0057）
    await clickNav(el, 'Skills')
    expect(el.textContent).toContain('spec-writing')
    expect(el.textContent).toContain('my-lint')
    expect(el.textContent).not.toContain('needs an open project')
    expect(skills).toHaveBeenCalled()
    // MCP 分区同理——全局清单列出；实况接口（宿主是项目级的）不调
    await clickNav(el, 'MCP services')
    expect(el.textContent).toContain('termius')
    expect(el.textContent).not.toContain('needs an open project')
    expect(mcpEntries).toHaveBeenCalled()
    // 2026-10-26：「自治」并入权限页，不再单列导航。
    for (const label of ['Permissions', 'Usage']) {
      await clickNav(el, label)
      expect(el.textContent).toContain('needs an open project')
    }
    for (const spy of [team, rules, mcp, reviewer, usage]) {
      expect(spy).not.toHaveBeenCalled()
    }
    root.unmount()
  })

  it('有项目上下文（默认）：分区照常取数', async () => {
    const team = vi.spyOn(api, 'team').mockResolvedValue([])
    vi.spyOn(api, 'presetRoles').mockResolvedValue([])
    vi.spyOn(api, 'listProviders').mockResolvedValue({ providers: [], slots: {} })
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Team')
    expect(team).toHaveBeenCalled()
    root.unmount()
  })
})

// settings-3col 票 02/03：list|detail 形态回归——选中出详情、项目层只读、
// 模板添加走 createRole 复制物化。
describe('SettingsPage list|detail 分区', () => {
  beforeEach(() => {
    vi.spyOn(api, 'logEnabled').mockResolvedValue(true)
    vi.spyOn(api, 'listProviders').mockResolvedValue({ providers: [], slots: {} })
  })
  afterEach(() => vi.restoreAllMocks())

  const clickNav = async (el: HTMLElement, label: string) => {
    const btn = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === label)!
    await act(async () => { btn.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
  }
  // ui-redesign 票 11（components E2）：列表是 listbox，条目从 role=button 改为 role=option。
  const clickText = async (el: HTMLElement, text: string) => {
    const btn = [...el.querySelectorAll<HTMLElement>('[role="option"], [role="button"], button')]
      .find((b) => b.textContent?.includes(text))!
    await act(async () => { btn.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
  }
  const type = async (el: HTMLElement, placeholder: string, value: string) => {
    const input = [...el.querySelectorAll('input')].find((i) => i.placeholder === placeholder)!
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
      setter.call(input, value)
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })
  }

  it('legacy project experience is labelled ungoverned while the original remains readable', async () => {
    vi.spyOn(api, 'listSkills').mockResolvedValue([
      { name: 'governance-legacy', description: 'fixture', origin: 'project', enabled: true, legacy_experience_blocks: 1 },
    ])
    vi.spyOn(api, 'skillFiles').mockResolvedValue(['SKILL.md'])
    vi.spyOn(api, 'readSkillFile').mockResolvedValue('## 经验\nOriginal legacy lesson')
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Skills')
    await clickText(el, 'governance-legacy')
    expect(el.textContent).toContain('Ungoverned experience')
    expect(el.textContent).toContain('Original legacy lesson')
    await act(async () => root.unmount())
  })

  it('skill original read failure remains visible rather than an empty successful preview', async () => {
    vi.spyOn(api, 'listSkills').mockResolvedValue([
      { name: 'unreadable-skill', description: '', origin: 'project', enabled: true },
    ])
    vi.spyOn(api, 'skillFiles').mockResolvedValue(['SKILL.md'])
    vi.spyOn(api, 'readSkillFile').mockRejectedValue(new Error('READ_FAILURE'))
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Skills')
    await clickText(el, 'unreadable-skill')
    expect(el.querySelector('[role="alert"]')?.textContent).toContain('READ_FAILURE')
    await act(async () => root.unmount())
  })

  const mcpEntries = [
    { name: 'termius', command: 'ssh-mcp', args: [], env: {}, cwd: null, disabled: false, transport: 'stdio' as const, url: null, headers: {}, origin: 'global' as const },
    { name: 'proj-svc', command: 'p-svc', args: [], env: {}, cwd: null, disabled: false, transport: 'stdio' as const, url: null, headers: {}, origin: 'project' as const },
  ]

  it('MCP：选中行出详情表单；项目层条目只读不给保存', async () => {
    vi.spyOn(api, 'mcpEntries').mockResolvedValue(mcpEntries)
    vi.spyOn(api, 'mcpServices').mockResolvedValue([])
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'MCP services')
    // 全局条目可编辑：command 字段回填
    await clickText(el, 'termius')
    const cmdInput = [...el.querySelectorAll('input')].find((i) => i.value === 'ssh-mcp')
    expect(cmdInput).toBeTruthy()
    // 项目层条目只读：提示语出现、无保存钮
    await clickText(el, 'proj-svc')
    expect(el.textContent).toContain('edit .hexagon/mcp.json')
    const saveBtn = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Save')
    expect(saveBtn).toBeUndefined()
    root.unmount()
  })

  it('MCP：搜索框过滤清单', async () => {
    vi.spyOn(api, 'mcpEntries').mockResolvedValue(mcpEntries)
    vi.spyOn(api, 'mcpServices').mockResolvedValue([])
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'MCP services')
    expect(el.textContent).toContain('termius')
    await type(el, 'Filter services…', 'proj')
    expect(el.textContent).not.toContain('termius')
    expect(el.textContent).toContain('proj-svc')
    root.unmount()
  })

  // 负责人反馈 2026-09：远程 MCP（context7）导入丢了 Authorization——
  // headers 全链缺失。扫描行带标数 chip、导入透传、详情可显可编。
  it('MCP 远程：扫描行显示标头数，导入仅传宿主引用', async () => {
    vi.spyOn(api, 'mcpEntries').mockResolvedValue([])
    vi.spyOn(api, 'scanExternalMcp').mockResolvedValue([
      {
        reference: 'scan-ref', name: 'context7', command: '', args: [], env: {}, cwd: null, disabled: false,
        transport: 'remote', url: 'https://mcp.context7.com/mcp',
        headers: { Authorization: '[stored:opaque]' }, origin: 'cursor', source_path: '/p', conflict: false,
      },
    ])
    const imp = vi.spyOn(api, 'importMcp').mockResolvedValue({ imported: 1, skipped: [] })
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'MCP services')
    await clickText(el, 'Scan local MCP')
    expect(el.textContent).toContain('1 headers')
    await clickText(el, 'Import (1)')
    // Reliability 22: only the scan reference crosses IPC; the host retains credentials.
    expect(vi.mocked(imp).mock.calls.at(-1)![0]).toEqual(['scan-ref'])
    root.unmount()
  })

  it('MCP initialization is shown as starting, not a failed service', async () => {
    vi.spyOn(api, 'mcpEntries').mockResolvedValue([
      { name: 'starting-peer', command: 'node', args: [], env: {}, cwd: null, disabled: false,
        transport: 'stdio', url: null, headers: {}, origin: 'global' },
    ])
    // I10 settings and capabilities share the versioned project-bound observation.
    vi.spyOn(api, 'mcpConfiguration').mockResolvedValue({ saved: [], unreadable: [],
      running: [{ name: 'starting-peer', version: 'candidate', running_version: null, captured_at: '2026-01-01', status: 'starting', announced_tools: [], reason: null }],
    })
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'MCP services')
    await clickText(el, 'starting-peer')
    expect(el.textContent).toContain('Applying…')
    await act(async () => root.unmount())
  })

  it('MCP 远程详情：headers 保留标记可编辑', async () => {
    vi.spyOn(api, 'mcpEntries').mockResolvedValue([
      {
        name: 'context7', command: '', args: [], env: {}, cwd: null, disabled: true,
        transport: 'remote' as const, url: 'https://mcp.context7.com/mcp',
        headers: { Authorization: '[stored:opaque]' }, origin: 'global' as const,
      },
    ])
    vi.spyOn(api, 'mcpServices').mockResolvedValue([])
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'MCP services')
    await clickText(el, 'context7')
    const headersTa = [...el.querySelectorAll('textarea')]
      // Reliability 22: a retention marker replaces the old plaintext assertion.
      .find((t) => t.value.includes('Authorization=[stored:opaque]'))
    expect(headersTa).toBeTruthy()
    // reliability 09: configured remote endpoint is visibly unavailable, not silently ready.
    expect(el.textContent).toContain('Remote transports are listed but not spawned yet')
    root.unmount()
  })

  it('Team（有项目）：选中 Agent 出 RoleEditor；从模板添加走 createRole', async () => {
    vi.spyOn(api, 'team').mockResolvedValue([
      { id: 'a1', role: 'reviewer', model_slot: 'chat', status: 'active', avatar_hash: null, avatar_override: false, model: null, duty: null, superior: null },
    ])
    const detail = vi.spyOn(api, 'agentDetail').mockResolvedValue({
      agent_id: 'a1', role: 'reviewer', status: 'active', model_slot: 'chat', custom: false,
      def: { duty: '审', reviewer: null, model_slot: 'chat', skills: [] }, globs: [], grants: [],
    })
    vi.spyOn(api, 'listRoleTemplates').mockResolvedValue([
      { def: { name: '插画师', duty: '出图', reviewer: null, model_slot: 'chat', globs: [], skills: [] }, origin: 'custom' },
    ])
    const createRole = vi.spyOn(api, 'createRole').mockResolvedValue('a2')
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Team')
    // 中列 Agent 行 → 右列 RoleEditor（agentDetail 被调）
    await clickText(el, 'reviewer')
    expect(detail).toHaveBeenCalledWith('a1')
    // 「从模板添加」→ 选择面板 → Add 物化进项目
    await clickText(el, 'From template')
    expect(el.textContent).toContain('插画师')
    const addBtn = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Add')!
    await act(async () => { addBtn.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(createRole).toHaveBeenCalledWith(expect.objectContaining({ name: '插画师' }))
    root.unmount()
  })

  it('Skills：选中出详情；详情头部 switch 切启停', async () => {
    vi.spyOn(api, 'listSkills').mockResolvedValue([
      { name: 'my-lint', description: '自建', origin: 'global', enabled: false },
    ])
    vi.spyOn(api, 'skillFiles').mockResolvedValue(['SKILL.md'])
    vi.spyOn(api, 'readSkillFile').mockResolvedValue('# x')
    const mute = vi.spyOn(api, 'setSkillMuted').mockResolvedValue(undefined)
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Skills')
    // 票 11：行内开关换成 A10 Switch（role=switch），不再是 input.switch
    // 行为变更（owner-followups-1015 #10，规范 E2「列表行不嵌开关」）：开关从列表行移到详情头部，先选中行再拿详情里的开关。
    // （#10 合入时此处漏改，#30 补上。）
    await act(async () => { el.querySelector<HTMLElement>('[role="option"][data-key="my-lint"]')!.click() })
    const sw = el.querySelector('[data-skill-detail] [role="switch"]')!
    await act(async () => { sw.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(mute).toHaveBeenCalledWith('my-lint', true)
    root.unmount()
  })

  // 详情面板限高 72vh：头行/文件签钉住，滚动只发生在内容区——
  // 长 SKILL.md 不再把整个设置列顶出视口。
  // ui-redesign 票 11（components E2，settings#skills）：列表 | 详情铺满设置右侧，详情位 ld-detail 自己滚动，
  // 列表不随之滚走——「不把整个设置列顶出去」由两栏各自滚动保证，72vh 卡片限高随原型撤掉。
  it('Skills 详情：面板限高且只有内容区滚动', async () => {
    vi.spyOn(api, 'listSkills').mockResolvedValue([
      { name: 'my-lint', description: '自建', origin: 'global', enabled: true },
    ])
    vi.spyOn(api, 'skillFiles').mockResolvedValue(['SKILL.md'])
    vi.spyOn(api, 'readSkillFile').mockResolvedValue('# x')
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Skills')
    await clickText(el, 'my-lint')
    const detail = el.querySelector<HTMLElement>('[data-skill-detail="my-lint"]')!
    const pane = detail.closest<HTMLElement>('[data-ld-detail]')!
    expect(pane.className).toContain('overflow-y-auto')
    expect(el.querySelector('[data-ld-list]')!.contains(detail)).toBe(false)
    expect(detail.querySelector('[data-skill-body]')!.textContent).toContain('x')
    root.unmount()
  })

  // 票 16B：阅读态不渲染 SKILL.md 的 frontmatter（曾显示成分隔线 +「name: … description: …」一段）。
  it('skill detail reading view drops the frontmatter', async () => {
    vi.spyOn(api, 'readSkillFile').mockResolvedValue('---\nname: my-lint\ndescription: d\n---\n# Usage\nbody')
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Skills')
    await clickText(el, 'my-lint')
    const body = el.querySelector('[data-skill-detail="my-lint"] [data-skill-body]')!
    expect(body.textContent).toContain('Usage')
    expect(body.textContent).not.toContain('name: my-lint')
    expect(body.querySelector('hr')).toBeNull()
    root.unmount()
  })

  // 取消=放弃未保存修改：不落盘、不刷新，再进编辑回到原文。
  // 快照必须是 SKILL.md 原文而非当前选中文件——切到 ref.md 签再取消，
  // 不能把 ref.md 正文灌回 SKILL.md 缓冲；保存后快照要跟盘上文本走。
  it('Skills 编辑：保存旁有取消；取消放弃修改且不保存', async () => {
    vi.spyOn(api, 'listSkills').mockResolvedValue([
      { name: 'my-lint', description: 'orig desc', origin: 'global', enabled: true },
    ])
    vi.spyOn(api, 'skillFiles').mockResolvedValue(['SKILL.md', 'ref.md'])
    let md = '# orig body'
    vi.spyOn(api, 'readSkillFile').mockImplementation((_n: string, f: string) =>
      Promise.resolve(f === 'ref.md' ? '# ref text' : md))
    const save = vi.spyOn(api, 'saveGlobalSkill').mockImplementation(async () => { md = '# saved body' })
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Skills')
    await clickText(el, 'my-lint')
    // 票 11：详情不再是 .panel，按 data-skill-detail 找
    const detail = () => el.querySelector<HTMLElement>('[data-skill-detail="my-lint"]')!
    const btn = (label: string) =>
      [...detail().querySelectorAll('button')].find((b) => b.textContent?.trim() === label)!
    const setVal = (node: HTMLInputElement | HTMLTextAreaElement, v: string) => {
      const proto = node instanceof HTMLTextAreaElement ? HTMLTextAreaElement : HTMLInputElement
      const setter = Object.getOwnPropertyDescriptor(proto.prototype, 'value')!.set!
      setter.call(node, v)
      node.dispatchEvent(new Event('input', { bubbles: true }))
    }
    // 切到 ref.md 签再进编辑——body 仍应是 SKILL.md 缓冲
    await clickText(el, 'ref.md')
    await act(async () => { btn('Edit').dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    const descInput = [...detail().querySelectorAll('input')].find((i) => i.value === 'orig desc')!
    const ta = detail().querySelector('textarea')!
    expect(ta.value).toBe('# orig body')
    // 编辑态 textarea 撑高（取代原 rows=14 的矮框）；票 11：撑高写在 A9 Textarea 外壳上
    expect(ta.closest('[data-slot="textarea"]')!.className).toContain('min-h-[40vh]')
    await act(async () => { setVal(descInput, 'changed'); setVal(ta, '# changed') })
    await act(async () => { btn('Cancel').dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(save).not.toHaveBeenCalled()
    expect(detail().querySelector('textarea')).toBeNull()
    // 再进编辑：字段回到 SKILL.md 原文，不是 ref.md 的内容
    await act(async () => { btn('Edit').dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(detail().querySelector('textarea')!.value).toBe('# orig body')
    expect([...detail().querySelectorAll('input')].some((i) => i.value === 'orig desc')).toBe(true)
    // 保存后取消：快照对齐盘上文本（服务端规范化重写后回读），不是保存前的旧稿
    await act(async () => { setVal(detail().querySelector('textarea')!, '# to save') })
    await act(async () => { btn('Save').dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(save).toHaveBeenCalled()
    await act(async () => { btn('Edit').dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(detail().querySelector('textarea')!.value).toBe('# saved body')
    await act(async () => { setVal(detail().querySelector('textarea')!, '# second edit') })
    await act(async () => { btn('Cancel').dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    await act(async () => { btn('Edit').dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(detail().querySelector('textarea')!.value).toBe('# saved body')
    root.unmount()
  })

  it('project skill editing uses a version-bound project command and never the global writer', async () => {
    vi.spyOn(api, 'listSkills').mockResolvedValue([{ name: 'project-skill', description: 'project', origin: 'project', enabled: true }])
    vi.spyOn(api, 'skillFiles').mockResolvedValue(['SKILL.md'])
    vi.spyOn(api, 'readSkillFile').mockResolvedValue('# Original')
    const document = { project_root: '/project', skill: 'project-skill', digest: 'version-1', content: '# Original' }
    vi.spyOn(api, 'projectSkillDocument').mockResolvedValue(document)
    const save = vi.spyOn(api, 'saveProjectSkillDocument').mockResolvedValue({ ...document, digest: 'version-2' })
    const globalSave = vi.spyOn(api, 'saveGlobalSkill')
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Skills')
    await clickText(el, 'project-skill')
    await clickText(el, 'Edit')
    expect(el.querySelector('textarea')?.value).toBe('# Original')
    await act(async () => { Array.from(el.querySelectorAll('button')).find((b) => b.textContent?.trim() === 'Save')?.click() })
    expect(save).toHaveBeenCalledWith(document)
    expect(globalSave).not.toHaveBeenCalled()
    root.unmount()
  })

  // 负责人反馈 2026-09：扫描结果平铺把整页顶出去——面板限高 40vh，
  // 标题与底部操作（全选/导入/取消）钉住，只有行列表滚。
  it('Skills 扫描：结果面板限高，只有行列表滚', async () => {
    vi.spyOn(api, 'listSkills').mockResolvedValue([])
    vi.spyOn(api, 'scanExternalSkills').mockResolvedValue(
      Array.from({ length: 20 }, (_, i) => ({
        name: `ext-${i}`, description: 'd', origin: 'cursor', path: `/p/${i}`, conflict: i === 0,
      })),
    )
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Skills')
    const scanBtn = [...el.querySelectorAll('button')]
      .find((b) => b.textContent?.trim() === 'Scan local skills')!
    await act(async () => { scanBtn.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    // 票 11：扫描面板换成 ScanPanel（限高 max-h-[40vh]，行列表 data-scan-rows 单独滚）
    const panel = el.querySelector<HTMLElement>('[data-scan-panel]')!
    expect(panel.className).toContain('max-h-[40vh]')
    const scrollers = [...panel.querySelectorAll<HTMLElement>('[data-scan-rows]')]
    expect(scrollers).toHaveLength(1)
    expect(scrollers[0].className).toContain('overflow-y-auto')
    expect(scrollers[0].textContent).toContain('ext-19')
    // 底部操作行在滚动区外
    expect(scrollers[0].textContent).not.toContain('Import')
    expect(panel.textContent).toContain('Import (19)')
    root.unmount()
  })

  // settings-density 02：名单字段=chip 行 + 弹窗勾选（owner 裁决，取代逗号输入框）
  it('模板编辑器：技能字段 chip 化，弹窗勾选追加', async () => {
    vi.spyOn(api, 'listRoleTemplates').mockResolvedValue([
      { def: { name: '插画师', duty: '出图', reviewer: null, model_slot: 'chat', globs: [], skills: ['my-lint'] }, origin: 'custom' },
    ])
    const listSkills = vi.spyOn(api, 'listSkills').mockResolvedValue([
      { name: 'spec-writing', description: '规格书写规范', origin: 'builtin', enabled: true },
      { name: 'my-lint', description: '自建', origin: 'global', enabled: true },
    ])
    const { el, root } = await render(<SettingsPage onBack={() => {}} projectless />)
    await clickNav(el, 'Team')
    await clickText(el, '插画师')
    // 已选值渲染为 chip，不再逗号文本框（票 11：chip 换成 A4 line Badge，按 data-entity-chip 找）
    const chip = el.querySelector('[data-entity-chip="my-lint"]')
    expect(chip).toBeTruthy()
    // 「+ Add」开弹窗——惰性加载清单
    const addBtn = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === '+ Add')!
    await act(async () => { addBtn.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(listSkills).toHaveBeenCalled()
    expect(el.querySelector('[role="dialog"]')).toBeTruthy()
    // 勾选 spec-writing → Done → chip 追加
    const row = [...el.querySelectorAll('label')].find((l) => l.textContent?.includes('spec-writing'))!
    const box = row.querySelector<HTMLInputElement>('input[type=checkbox]')!
    await act(async () => { box.click() })
    const done = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Done')!
    await act(async () => { done.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(el.querySelector('[role="dialog"]')).toBeNull()
    const chips = [...el.querySelectorAll('[data-entity-chip]')].map((c) => c.textContent)
    expect(chips.some((c) => c?.includes('spec-writing'))).toBe(true)
    root.unmount()
  })
})

// diagnostic-records 票 01：「日志」分区——开关从通用页搬来、四类筛选、
// projectless 宿主可见 + 非宿主提示先开项目、行展开出 id。
describe('SettingsPage 日志分区（diagnostic-records 票 01）', () => {
  const rec = (over: Partial<DiagRecord>): DiagRecord => ({
    ts: '2026-09-18T11:05:12Z', class: '判定', level: 'debug',
    project: 'p1', project_root: '/tmp/project', project_generation: 1, session_id: null, reference: null,
    agent: 'a0', activation: 'sr1', trace: '512',
    branch: 'permission', code: 'autonomy_allow', ms: 3, ...over,
  })
  const ROWS: DiagRecord[] = [
    rec({ class: '宿主', branch: 'startup', code: 'app_start', project: null, agent: null, activation: null, trace: null }),
    rec({ class: '宿主', branch: 'credentials', code: 'dev_file', project: null, agent: null, activation: null, trace: null }),
    rec({ class: '拒绝', level: 'warn', branch: 'set_autonomy', code: 'gears_removed', agent: null, activation: null, trace: null }),
    rec({}),
    rec({ class: '槽位', level: 'warn', branch: 'execute_judgment', code: 'jev_unbound', trace: null }),
    rec({ class: '拒绝', level: 'warn', branch: 'tool_action', code: 'outcome_unknown', reference: { kind: 'action', id: { id: 'action-real', event_id: 42 } } }),
    rec({ class: '拒绝', level: 'warn', branch: 'tool_action', code: 'legacy_unknown', reference: { kind: 'action', id: { id: 'action-legacy', event_id: null } } }),
  ]

  beforeEach(() => {
    useUiStore.setState({ projectRoot: '/tmp/project', projectGeneration: 1 })
    vi.spyOn(api, 'logEnabled').mockResolvedValue(true)
    // 过滤口径与 core records() 对齐——mock 不是替身语义，是同一份形状。
    vi.spyOn(api, 'diagnosticRecords').mockImplementation(async (proj, cls) => {
      const records = ROWS.filter((r) => (cls ? r.class === cls : true)).filter((r) =>
        proj ? r.project === proj || r.class === '宿主' : r.class === '宿主',
      )
      return { records, state: records.length ? 'records' : 'empty', dropped_lines: 0, truncated: false, unknown_count: 0 }
    })
  })
  afterEach(() => vi.restoreAllMocks())

  const clickNav = async (el: HTMLElement, label: string) => {
    const btn = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === label)!
    await act(async () => { btn.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
  }

  it('左栏有「日志」；开关在此页而不在通用页', async () => {
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    // 通用页不再有诊断开关（票 01：搬家）。票 11：开关换成 A10 Switch（role=switch）。
    expect(el.textContent).not.toContain('Diagnostic logging')
    expect(el.querySelector('[role="switch"]')).toBeNull()
    await clickNav(el, 'Logs')
    expect(el.textContent).toContain('Diagnostic logging')
    const box = el.querySelector('[role="switch"]')
    expect(box).toBeTruthy()
    root.unmount()
  })

  it('行渲染：全部四类同列；展开出项目/Agent/激活/轨迹 id', async () => {
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Logs')
    expect(el.textContent).toContain('app_start')
    expect(el.textContent).toContain('gears_removed')
    expect(el.textContent).toContain('autonomy_allow')
    expect(el.textContent).toContain('jev_unbound')
    // 未展开时看不到 id 值——展开 permission 行。
    const row = [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('autonomy_allow'))!
    await act(async () => { row.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(el.textContent).toContain('a0')
    expect(el.textContent).toContain('sr1')
    expect(el.textContent).toContain('512')
    root.unmount()
  })

  it('真实 unknown-action 引用经事件关联后可用现有 timeline jump 定位', async () => {
    const jumped: number[] = []
    const listen = (event: Event) => jumped.push((event as CustomEvent<number>).detail)
    window.addEventListener('hexagon:timeline-jump', listen)
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Logs')
    const row = [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('outcome_unknown'))!
    await act(async () => { row.click() })
    const locate = [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('Locate in timeline'))!
    expect(locate).toBeTruthy()
    await act(async () => { locate.click() })
    expect(jumped).toEqual([42])
    window.removeEventListener('hexagon:timeline-jump', listen)
    root.unmount()
  })

  it('未验证或旧 action 引用不显示 timeline jump', async () => {
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Logs')
    const row = [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('legacy_unknown'))!
    await act(async () => { row.click() })
    expect([...el.querySelectorAll('button')].some((b) => b.textContent?.includes('Locate in timeline'))).toBe(false)
    root.unmount()
  })

  it('项目身份切换当帧清除旧日志且迟到同筛选响应不串项目', async () => {
    const pending: Array<(value: { records: DiagRecord[]; state: string; dropped_lines: number; truncated: boolean; unknown_count: number }) => void> = []
    vi.spyOn(api, 'diagnosticRecords').mockImplementation(() => new Promise(resolve => pending.push(resolve)))
    useUiStore.setState({ projectRoot: '/project-a', projectGeneration: 1 })
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Logs')
    expect(pending.length).toBeGreaterThan(0)
    await act(async () => pending.shift()!({ records: [rec({ code: 'project-a-row' })], state: 'records', dropped_lines: 0, truncated: false, unknown_count: 0 }))
    expect(el.textContent).toContain('project-a-row')
    // I01: applying rows no longer triggers a second read. Start an actual
    // refresh in A before switching, so this delayed response belongs to A.
    await act(async () => el.querySelector<HTMLButtonElement>('button[aria-label="Refresh"]')!.click())
    await act(async () => { useUiStore.setState({ projectRoot: '/project-b', projectGeneration: 2 }) })
    expect(el.textContent).not.toContain('project-a-row')
    expect(pending.length).toBeGreaterThan(0)
    await act(async () => pending.shift()!({ records: [rec({ code: 'late-project-a-row' })], state: 'records', dropped_lines: 0, truncated: false, unknown_count: 0 }))
    expect(el.textContent).not.toContain('late-project-a-row')
    root.unmount()
  })

  it('null 到 ready 不发送无身份 p1 读请求且只显示已验证响应', async () => {
    const spy = vi.spyOn(api, 'diagnosticRecords').mockResolvedValue({ records: [rec({ code: 'verified-row' })], state: 'records', dropped_lines: 0, truncated: false, unknown_count: 2 })
    useUiStore.setState({ projectRoot: null, projectGeneration: null })
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Logs')
    expect(spy).not.toHaveBeenCalled()
    expect(el.textContent).toContain('Waiting for project identity')
    await act(async () => { useUiStore.setState({ projectRoot: '/verified', projectGeneration: 8 }) })
    expect(spy).toHaveBeenCalledWith('p1', null)
    expect(el.textContent).toContain('verified-row')
    expect(el.textContent).toContain('2 historical record(s) with unknown origin omitted')
    expect(el.textContent).not.toContain('/other')
    root.unmount()
    useUiStore.setState({ projectRoot: '/tmp/project', projectGeneration: 1 })
  })

  it('分类筛选把词表字面量发给 core', async () => {
    const spy = vi.spyOn(api, 'diagnosticRecords')
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Logs')
    await clickNav(el, 'Rejected')
    expect(spy).toHaveBeenLastCalledWith('p1', '拒绝')
    expect(el.textContent).toContain('gears_removed')
    expect(el.textContent).not.toContain('autonomy_allow')
    await clickNav(el, 'Host')
    expect(spy).toHaveBeenLastCalledWith('p1', '宿主')
    expect(el.textContent).toContain('app_start')
    root.unmount()
  })

  it('projectless：宿主记录照常列出；选非宿主类提示先开项目', async () => {
    const { el, root } = await render(<SettingsPage onBack={() => {}} projectless />)
    await clickNav(el, 'Logs')
    // project=null → 只剩宿主；提示的不是空列表。
    expect(el.textContent).toContain('app_start')
    expect(el.textContent).toContain('dev_file')
    expect(el.textContent).not.toContain('gears_removed')
    expect(el.textContent).not.toContain('autonomy_allow')
    await clickNav(el, 'Decision')
    expect(el.textContent).toContain('Open a project first')
    // 宿主类仍能看。
    await clickNav(el, 'Host')
    expect(el.textContent).toContain('app_start')
    root.unmount()
  })

  it('只有记录列表滚动：开关与筛选条钉在滚动区外', async () => {
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Logs')
    // 滚动容器 = 含记录行的表体卡（票 11：A21 表格，data-logs-scroll）。
    const scroller = el.querySelector<HTMLElement>('[data-logs-scroll]')!
    expect(scroller.className).toContain('overflow-y-auto')
    expect(scroller.textContent).toContain('app_start')
    // 开关和筛选按钮不在滚动区里。票 11：开关是 role=switch，刷新是带可读名的图标按钮。
    expect(scroller.querySelector('[role="switch"]')).toBeNull()
    const refresh = el.querySelector('button[aria-label="Refresh"]')!
    expect(scroller.contains(refresh)).toBe(false)
    // 记录行在滚动区里。
    const row = [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('app_start'))!
    expect(scroller.contains(row)).toBe(true)
    root.unmount()
  })

  it('拨动开关发 set_log_enabled 并重拉记录', async () => {
    const setSpy = vi.spyOn(api, 'setLogEnabled').mockResolvedValue(undefined)
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Logs')
    const box = el.querySelector<HTMLButtonElement>('[role="switch"]')!
    await act(async () => {
      box.click()
      // onChange 是异步链（setLogEnabled → refresh）——给一轮微任务再断言，
      // 否则 setRows 落在 act 外。
      await new Promise((r) => setTimeout(r, 0))
    })
    expect(setSpy).toHaveBeenCalledWith(false)
    root.unmount()
  })

  it('keeps the previous result visible across a read failure and replaces it on retry', async () => {
    let finish!: (v: Awaited<ReturnType<typeof api.diagnosticRecords>>) => void
    const records = (code: string) => ({ records: [rec({ code })], state: 'records', dropped_lines: 0, truncated: false, unknown_count: 0 })
    const read = vi.spyOn(api, 'diagnosticRecords').mockImplementation(() => new Promise(resolve => { finish = resolve }))
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Logs')
    expect(el.textContent).toContain('Loading diagnostic records')
    read.mockResolvedValue(records('before_read_failure'))
    await act(async () => finish(records('before_read_failure')))
    expect(el.textContent).toContain('before_read_failure')
    read.mockRejectedValue({ code: 'io', message: 'diagnostic log unavailable' })
    const refresh = () => act(async () => el.querySelector<HTMLButtonElement>('button[aria-label="Refresh"]')!.click())
    await refresh()
    expect(el.textContent).toContain('Showing older diagnostic records')
    expect(el.textContent).toContain('diagnostic log unavailable')
    expect(el.textContent).toContain('before_read_failure')
    read.mockResolvedValue(records('after_read_retry'))
    await refresh()
    expect(el.textContent).toContain('after_read_retry')
    expect(el.textContent).not.toContain('Showing older diagnostic records')
    expect(el.textContent).not.toContain('diagnostic log unavailable')
    root.unmount()
  })

  it('开关失败时回读实际值并保留失败原因', async () => {
    vi.spyOn(api, 'setLogEnabled').mockRejectedValue(new Error('permission denied'))
    vi.spyOn(api, 'logEnabled').mockResolvedValue(true)
    const { el, root } = await render(<SettingsPage onBack={() => {}} />)
    await clickNav(el, 'Logs')
    await act(async () => { el.querySelector<HTMLButtonElement>('[role="switch"]')!.click(); await new Promise((r) => setTimeout(r, 0)) })
    expect(el.textContent).toContain('permission denied')
    expect(el.querySelector<HTMLElement>('[role="switch"]')?.getAttribute('aria-checked')).toBe('true')
    root.unmount()
  })
})

// Owner 2026-10-01: a remembered command must expose its execution scope;
// the same text must not imply that offline approval also grants network access.
it('shows remembered shell network, background and session boundaries', async () => {
  vi.spyOn(api, 'logEnabled').mockResolvedValue(true)
  vi.spyOn(api, 'listProviders').mockResolvedValue({ providers: [], slots: {} })
  vi.spyOn(api, 'permissionRules').mockResolvedValue([
    { id: 'offline', project_shared: false, agent_id: 'a1', tool: 'bash', shape: 'npm test', domain: null, effect: 'allow', scope: 'project', created_at: '2026-10-01', network_allowed: false, background_allowed: false, session_name: null },
    { id: 'online', project_shared: true, agent_id: null, tool: 'bash', shape: 'exact:npm run dev', domain: null, effect: 'allow', scope: 'project', created_at: '2026-10-01', network_allowed: true, background_allowed: true, session_name: 'preview' },
  ])
  const { el, root } = await render(<SettingsPage onBack={() => {}} />)
  const nav = [...el.querySelectorAll('button')].find(b => b.textContent?.trim() === 'Permissions')!
  await act(async () => { nav.click() })
  expect(el.textContent).toContain('Network disabled')
  expect(el.textContent).toContain('Foreground only')
  expect(el.textContent).toContain('No named session')
  expect(el.textContent).toContain('Network allowed')
  expect(el.textContent).toContain('Background allowed')
  expect(el.textContent).toContain('Session: preview')
  // ADR 0079: old rules retain scope, new project rules are visibly shared.
  expect(el.textContent).toContain('Legacy permission')
  expect(el.textContent).toContain('Shared project permission')
  expect(el.textContent).toContain('Run command: npm run dev')
  await act(async () => root.unmount())
  el.remove()
  vi.restoreAllMocks()
})
