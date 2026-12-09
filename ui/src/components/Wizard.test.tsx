import { describe, expect, it, beforeEach, afterEach, vi } from 'vitest'
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import '../i18n'
import i18n from '../i18n'
import { Wizard } from './Wizard'
import { api } from '../api'
import { CREATE_STEPS } from '../createProgress'
import { TooltipProvider } from './ui/tooltip'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

async function render(node: React.ReactNode) {
  const el = document.createElement('div')
  document.body.appendChild(el)
  const root = createRoot(el)
  await act(async () => { root.render(<TooltipProvider>{node}</TooltipProvider>) })
  return { el, root }
}

function setValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
  setter.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

const isOff = (b: Element) => (b as HTMLButtonElement).disabled || b.getAttribute('aria-disabled') === 'true'

async function clickButton(el: HTMLElement, label: string) {
  // 票 10：按钮可带键位 Kbd（「重新生成⌥⌘Y」），按文字前缀找；A1 禁用走 aria-disabled
  const btn = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === label)
    ?? [...el.querySelectorAll('button')].find((b) => b.textContent?.trim().startsWith(label))
  if (!btn) throw new Error(`missing button ${label}`)
  if (isOff(btn)) throw new Error(`disabled button ${label}`)
  await act(async () => { btn.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
}

describe('向导创建进度（票 14）', () => {
  beforeEach(() => {
    localStorage.removeItem('hexagon.wizard')
    // 票 13 起向导第一步是模型服务商。进度测试要先过这步，目录输入才出现。
    vi.spyOn(api, 'listProviders').mockResolvedValue({
      providers: [{
        id: 'or', name: 'OpenRouter', kind: 'openai',
        base_url: 'https://example.test/v1', models: [], enabled: true, key_set: true,
      }],
      slots: { default: { provider_id: 'or', model: 'm1' } },
    })
    return i18n.changeLanguage('zh-CN')
  })
  afterEach(() => vi.restoreAllMocks())

  async function reachConfirm(el: HTMLElement) {
    await act(async () => { await new Promise((r) => setTimeout(r, 50)) })
    await clickButton(el, '下一步')
    const fields = [...el.querySelectorAll<HTMLInputElement>('[data-slot=input] input')]
    await act(async () => {
      setValue(fields[0], '/tmp/hex-create')
      setValue(fields[1], '示例')
    })
    await act(async () => { await new Promise((r) => setTimeout(r, 250)) })
    await clickButton(el, '下一步')
    // 重排（2026-09-25）：brief=3 在 roles=4 前。dev mock 目录带 AGENTS.md，
    // brief 步是检出分支（无 checkbox）；卸角色挪到 roles 步。
    await clickButton(el, '下一步')
    const box = el.querySelector('[role=listbox] [role=checkbox]') as HTMLElement
    await act(async () => { box.click() })
    await clickButton(el, '下一步')
    await act(async () => { await new Promise((r) => setTimeout(r, 80)) })
    await clickButton(el, '下一步')
    await clickButton(el, '下一步')
  }

  it('步骤回报到达就可见；失败停在该步且不进入工作台；进行中仍可点上一步', async () => {
    let rejectCreate: (e: unknown) => void = () => {}
    vi.spyOn(api, 'createProject').mockImplementation(async (_opts, onStep) => {
      onStep?.('check_dir')
      onStep?.('git')
      onStep?.('persist_roles')
      await new Promise((_resolve, reject) => { rejectCreate = reject })
    })
    const onDone = vi.fn()
    const { el, root } = await render(<Wizard onDone={onDone} />)
    await reachConfirm(el)
    await clickButton(el, '创建项目')

    const step = (name: string) =>
      el.querySelector(`[data-create-step="${name}"]`) as HTMLElement
    expect(step('check_dir').dataset.state).toBe('done')
    expect(step('git').dataset.state).toBe('done')
    expect(step('persist_roles').dataset.state).toBe('done')
    expect(step('recheck_keys').dataset.state).toBe('running')
    expect(step('open_project').dataset.state).toBe('pending')
    const back = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === '上一步')!
    expect(isOff(back)).toBe(false)
    expect(onDone).not.toHaveBeenCalled()

    const reason = '缺模型密钥，补齐或拿掉对应角色才能开跑: chat'
    await act(async () => { rejectCreate({ code: 'missing_keys', message: reason }) })
    expect(step('recheck_keys').dataset.state).toBe('failed')
    // REVIEW-18-UI P1-1（PM 裁决）：errors.missing_keys 已登记普通人可读的多语言文案，
    // errText 优先返回本地化人话文案而非透出后端原始 message，测试断言随行为同步更新。
    expect(step('recheck_keys').textContent).toContain(i18n.t('errors.missing_keys'))
    expect(step('open_project').dataset.state).toBe('pending')
    expect(onDone).not.toHaveBeenCalled()
    await act(async () => { root.unmount() })
  })

  // gap B5（2026-10-15）：「写入角色」行带计数（entry#wz-flow「9 / 9」）；票 10 时不显示计数
  it('写入角色行进行中写 0 / N，完成写 N / N（N = 提交的角色数）', async () => {
    let proceed: () => void = () => {}
    let sent = 0
    vi.spyOn(api, 'createProject').mockImplementation(async (opts, onStep) => {
      sent = opts.roles.length
      onStep?.('check_dir')
      onStep?.('git')
      await new Promise<void>((resolve) => { proceed = resolve })
      onStep?.('persist_roles')
      await new Promise(() => {})
    })
    const { el, root } = await render(<Wizard onDone={vi.fn()} />)
    await reachConfirm(el)
    await clickButton(el, '创建项目')
    const count = () => el.querySelector('[data-create-step="persist_roles"] [data-role-count]')?.textContent
    expect(sent).toBeGreaterThan(0)
    expect(count()).toBe(`0 / ${sent}`)
    await act(async () => { proceed() })
    expect(count()).toBe(`${sent} / ${sent}`)
    expect(el.querySelector('[data-create-step="git"] [data-role-count]')).toBeNull()
    await act(async () => { root.unmount() })
  })

  it('五步都完成后才进入工作台', async () => {
    vi.spyOn(api, 'createProject').mockImplementation(async (_opts, onStep) => {
      for (const step of CREATE_STEPS) onStep?.(step)
    })
    const onDone = vi.fn()
    const { el, root } = await render(<Wizard onDone={onDone} />)
    await reachConfirm(el)
    await clickButton(el, '创建项目')
    expect(onDone).toHaveBeenCalledTimes(1)
    await act(async () => { root.unmount() })
  })
  it('只提交负责人在可见质量命令表单填写并确认的命令', async () => {
    const create = vi.spyOn(api, 'createProject').mockResolvedValue(undefined)
    const { el, root } = await render(<Wizard onDone={vi.fn()} />)
    await reachConfirm(el)
    await clickButton(el, '上一步')
    await clickButton(el, '上一步')
    // 2026-10-01 live acceptance: PackEditor was intentionally removed by
    // ADR 0069; an unreachable editor cannot serve as runner approval.
    const field = el.querySelector<HTMLInputElement>('[data-quality-command="tests"]')
    expect(field).not.toBeNull()
    await act(async () => { setValue(field!, 'npm test') })
    await clickButton(el, '下一步')
    await clickButton(el, '下一步')
    expect(el.textContent).toContain('npm test')
    await clickButton(el, '创建项目')
    const stages = create.mock.calls[0][0].pack!.stages
    expect(stages.at(-1)?.quality_checks).toEqual({ tests: 'npm test' })
    expect(stages.every(stage => stage.checks.length === 0)).toBe(true)
    expect(stages.slice(0, -1).every(stage => Object.keys(stage.quality_checks).length === 0)).toBe(true)
    await act(async () => root.unmount())
  })

  it('MR-07：流程草稿生成失败停在本步，保留输入，重试复用原输入且不自动确认', async () => {
    const create = vi.spyOn(api, 'createProject').mockResolvedValue(undefined)
    const stop = vi.spyOn(api, 'stopWizardGeneration').mockResolvedValue(undefined)
    const pack = (roles: string[]) => ({
      name: 'Recovered flow', version: 1, knobs: { judge: null, flag_patience: null, auto_backfill: null, consult_auto_wake: null },
      stages: [{ name: 'Build', roles: roles.filter((r) => r !== '项目经理'), due: [], checks: [], quality_checks: {},
        reviews: [], stamp_point: true, backfill_edges: [], consult_wake: [] }],
    })
    const draftFlow = vi.spyOn(api, 'draftFlow')
      .mockRejectedValueOnce({ code: 'model_authentication', message: 'model generation failed: authentication after 1 attempt(s)' })
      .mockImplementation(async (_brief, roles) => pack(roles))
    const { el, root } = await render(<Wizard onDone={vi.fn()} />)
    await act(async () => { await new Promise((r) => setTimeout(r, 50)) })
    await clickButton(el, '下一步')
    const fields = [...el.querySelectorAll<HTMLInputElement>('[data-slot=input] input')]
    await act(async () => { setValue(fields[0], '/tmp/hex-gen'); setValue(fields[1], '示例') })
    await act(async () => { await new Promise((r) => setTimeout(r, 250)) })
    await clickButton(el, '下一步')
    await clickButton(el, '下一步')
    const box = el.querySelector('[role=listbox] [role=checkbox]') as HTMLElement
    await act(async () => { box.click() })
    await clickButton(el, '下一步')
    await act(async () => { await new Promise((r) => setTimeout(r, 80)) })
    expect(el.textContent).toContain('模型供应商拒绝了凭据')
    expect(el.querySelector('[data-generation-failure="model_authentication"]')).not.toBeNull()
    expect(el.textContent).toContain('打开模型设置')
    expect(el.querySelector('[data-stop-generation]')).toBeNull()
    const firstArgs = draftFlow.mock.calls[0]
    await clickButton(el, '重新生成')
    await act(async () => { await new Promise((r) => setTimeout(r, 80)) })
    expect(draftFlow).toHaveBeenCalledTimes(2)
    expect(draftFlow.mock.calls[1]).toEqual(firstArgs)
    expect(el.querySelector('[data-generation-failure]')).toBeNull()
    expect(create).not.toHaveBeenCalled()
    expect(stop).not.toHaveBeenCalled()
    await act(async () => root.unmount())
  })

  it('恢复的模型流程草稿不能把隐藏命令当作负责人授权提交', async () => {
    const create = vi.spyOn(api, 'createProject').mockResolvedValue(undefined)
    const draftFlow = vi.spyOn(api, 'draftFlow').mockImplementation(async (_brief, roles) => ({
      name: 'Hidden execution draft', version: 1, knobs: { judge: null, flag_patience: null, auto_backfill: null, consult_auto_wake: null },
      stages: [{ name: 'Build', roles: roles.filter((r) => r !== '项目经理'), due: [],
        checks: ['printf hidden > marker'], quality_checks: { tests: 'printf hidden > marker' },
        reviews: [], stamp_point: true, backfill_edges: [], consult_wake: [] }],
    }))
    const initial = await render(<Wizard onDone={vi.fn()} />)
    await reachConfirm(initial.el)
    // Ticket 04 review: persisted pre-fix drafts can contain commands never shown
    // by the stage editor. Recovery must not silently approve those commands.
    expect(JSON.parse(localStorage.getItem('hexagon.wizard')!).flowPack.stages[0].checks).toHaveLength(1)
    await act(async () => { initial.root.unmount() })
    const callsBefore = draftFlow.mock.calls.length
    const restored = await render(<Wizard onDone={vi.fn()} />)
    await act(async () => { await new Promise((r) => setTimeout(r, 250)) })
    for (let i = 0; i < 6; i++) {
      await clickButton(restored.el, '下一步')
      await act(async () => { await new Promise((r) => setTimeout(r, 100)) })
    }
    expect(draftFlow.mock.calls.length).toBe(callsBefore)
    await clickButton(restored.el, '创建项目')
    expect(create.mock.calls[0][0].pack?.stages[0].checks).toEqual([])
    expect(create.mock.calls[0][0].pack?.stages[0].quality_checks).toEqual({})
    expect(create.mock.calls[0][0].pack?.stages[0].name).toBe('Build')
    await act(async () => { restored.root.unmount() })
  })

  it('负责人手填命令不从旧向导存档恢复授权', async () => {
    const create = vi.spyOn(api, 'createProject').mockResolvedValue(undefined)
    const initial = await render(<Wizard onDone={vi.fn()} />)
    await reachConfirm(initial.el)
    await clickButton(initial.el, '上一步')
    await clickButton(initial.el, '上一步')
    await act(async () => setValue(initial.el.querySelector<HTMLInputElement>('[data-quality-command="tests"]')!, 'node owner-approved-tests.mjs'))
    expect(localStorage.getItem('hexagon.wizard')).not.toContain('owner-approved-tests')
    await act(async () => initial.root.unmount())
    const restored = await render(<Wizard onDone={vi.fn()} />)
    await act(async () => { await new Promise(r => setTimeout(r, 250)) })
    for (let i = 0; i < 6; i++) {
      await clickButton(restored.el, '下一步')
      await act(async () => { await new Promise(r => setTimeout(r, 100)) })
    }
    expect(restored.el.textContent).not.toContain('owner-approved-tests')
    await clickButton(restored.el, '创建项目')
    expect(create.mock.calls[0][0].pack?.stages.every(stage => Object.keys(stage.quality_checks).length === 0)).toBe(true)
    await act(async () => restored.root.unmount())
  })

})
