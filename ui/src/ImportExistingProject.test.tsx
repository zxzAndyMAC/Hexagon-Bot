// SPEC-18 导入既有项目 UI 自动化测试：
// 覆盖 Launcher 入口与 NotAProject 互转、三档预检与特例已有项目、R3 CreateInterrupted 手动指引（E10b）、
// R5 inspect_dir 慢预检「放弃等待」与 generation/epoch 竞态丢弃、DSPEC-18-FU2 创建=提交点与回滚边界、
// 向导导入模式分化（简报可选 / 已有说明文件可选补充 + ImportWritesInstructions 永不传 agentsMd）、写盘承诺三问、
// 已开项目离开守卫、快捷键与无障碍属性、以及导入后第一屏衔接（C13）。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import i18n from './i18n'
import { api } from './api'
import { dirPicker } from './dirPicker'
import { ACTIONS, bindingFor, resetBinding, setBinding } from './keymap'
import { leaveProjectToImport } from './projectSwitch'
import { useUiStore } from './store'
import { Launcher } from './components/Launcher'
import { IntakeCard } from './components/IntakeCard'
import { TooltipProvider } from './components/ui/tooltip'
import type { DirReport } from './gen/DirReport'
import type { PackDef } from './gen/PackDef'
import {
  advance, button, click, currentStep, isOff, nextBtn, readyDoc, renderWizard, report,
  setInput, setTextArea, settle, unmount,
} from './wizardTestUtils'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const SAMPLE_PACK: PackDef = {
  name: 'Spec Flow',
  version: 1,
  stages: [{
    name: 'Implement',
    roles: ['项目经理'],
    due: ['Code'],
    checks: [],
    reviews: [],
    stamp_point: true,
    backfill_edges: [],
    consult_wake: [],
    quality_checks: {},
  }],
  knobs: { judge: null, flag_patience: null, auto_backfill: null, consult_auto_wake: null },
}

const SAMPLE_ROLES = [
  { def: { name: '项目经理', duty: '协调', reviewer: null, model_slot: 'default', globs: [], skills: [] }, origin: 'builtin' as const },
]

function deferred<T>() {
  let resolve!: (v: T) => void
  let reject!: (e: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

async function renderNode(node: React.ReactNode) {
  const el = document.createElement('div')
  document.body.appendChild(el)
  const root = createRoot(el)
  await act(async () => {
    root.render(<TooltipProvider>{node}</TooltipProvider>)
    await Promise.resolve()
  })
  return { el, root }
}

describe('Launcher 导入入口、防复制说明、互转引导与快捷键（E11 / SPEC-18 §7.1）', () => {
  let root: Root | undefined
  let el: HTMLElement | undefined

  beforeEach(async () => {
    localStorage.clear()
    await i18n.changeLanguage('zh-CN')
    vi.spyOn(api, 'recentProjects').mockResolvedValue([])
    vi.spyOn(api, 'listRoleTemplates').mockResolvedValue(SAMPLE_ROLES)
    vi.spyOn(api, 'presetPacks').mockResolvedValue([])
    vi.spyOn(api, 'listProviders').mockResolvedValue(readyDoc)
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({ canonical_dir: '/repo/existing', git_root: '/repo/existing' }))
  })

  afterEach(async () => {
    if (root) await act(async () => { root!.unmount() })
    el?.remove()
    root = undefined
    el = undefined
    localStorage.clear()
    resetBinding('importProject')
    resetBinding('cancelImportPreflight')
    vi.restoreAllMocks()
  })

  it('操作条呈现一等入口「导入既有项目…」「打开项目…」「空白新建」及防复制副说明，Tab 序与无障碍绑定正确', async () => {
    vi.spyOn(dirPicker, 'available').mockReturnValue(true)
    ;({ el, root } = await renderNode(<Launcher onOpen={() => {}} />))
    const importBtn = el!.querySelector('[data-import-existing]') as HTMLButtonElement
    const openBtn = el!.querySelector('[data-open-project]') as HTMLButtonElement
    const blankBtn = el!.querySelector('[data-blank-new]') as HTMLButtonElement
    const note = el!.querySelector('#launch-import-note') as HTMLElement

    expect(importBtn.textContent).toContain('导入既有项目…')
    expect(importBtn.dataset.variant).toBe('default')
    expect(importBtn.dataset.size).toBe('md')
    expect(importBtn.getAttribute('aria-describedby')).toBe('launch-import-note')
    expect(openBtn.textContent).toContain('打开项目…')
    expect(openBtn.dataset.variant).toBe('default')
    expect(blankBtn.textContent).toContain('空白新建')
    expect(blankBtn.dataset.variant).toBe('ghost')
    expect(note.textContent).toContain('不复制或移动文件')

    // 确认 Tab 顺序：导入既有项目 → 打开项目 → 空白新建
    const order = [...el!.querySelectorAll('button')].filter((b) => [importBtn, openBtn, blankBtn].includes(b))
    expect(order).toEqual([importBtn, openBtn, blankBtn])
  })

  it('非桌面端无原生目录选择器时，导入与打开按钮禁用（aria-disabled）但仍保留在 DOM 中可聚焦', async () => {
    vi.spyOn(dirPicker, 'available').mockReturnValue(false)
    ;({ el, root } = await renderNode(<Launcher onOpen={() => {}} />))
    const importBtn = el!.querySelector('[data-import-existing]') as HTMLButtonElement
    const openBtn = el!.querySelector('[data-open-project]') as HTMLButtonElement
    expect(isOff(importBtn)).toBe(true)
    expect(isOff(openBtn)).toBe(true)
    expect(importBtn.disabled).toBe(false) // A1: aria-disabled 而非原生 disabled
  })

  it('点击「导入既有项目…」选文件夹后：服务商就绪直达 ② 目录与预检；未就绪停 ① 服务商步守门', async () => {
    vi.spyOn(dirPicker, 'available').mockReturnValue(true)
    vi.spyOn(dirPicker, 'pick').mockResolvedValue('/repo/existing')
    ;({ el, root } = await renderNode(<Launcher onOpen={() => {}} />))
    await click(el!.querySelector('[data-import-existing]'))
    await settle(150)

    expect(el!.querySelector('[data-wizard]')?.getAttribute('data-wizard-mode')).toBe('import')
    expect(currentStep(el!)).toBe('dir')
    expect(el!.textContent).toContain('目录与预检')

    // 未就绪服务商场景：绝不绕过 providerStepReady
    await act(async () => { root!.unmount() })
    el!.remove()
    localStorage.clear()
    vi.spyOn(api, 'listProviders').mockResolvedValue({ providers: [], slots: {} })
    ;({ el, root } = await renderNode(<Launcher onOpen={() => {}} />))
    await click(el!.querySelector('[data-import-existing]'))
    await settle(150)
    expect(currentStep(el!)).toBe('providers')
  })

  it('从「打开项目…」选到普通文件夹（not_a_project）就地引导「作为既有项目导入」并带入预检，不弹冷冰冰错误 toast', async () => {
    vi.spyOn(dirPicker, 'available').mockReturnValue(true)
    vi.spyOn(dirPicker, 'pick').mockResolvedValue('/repo/plain-folder')
    vi.spyOn(api, 'openRecent').mockRejectedValue({ code: 'not_a_project', message: 'not a project' })
    const toastSpy = vi.spyOn(useUiStore.getState(), 'pushToast')
    ;({ el, root } = await renderNode(<Launcher onOpen={() => {}} />))

    await click(el!.querySelector('[data-open-project]'))
    await settle(50)

    expect(toastSpy).not.toHaveBeenCalled()
    const route = el!.querySelector('[data-not-a-project-route]') as HTMLElement
    expect(route).not.toBeNull()
    expect(route.textContent).toContain('这个文件夹还不是 Hexagon 项目')
    const importAction = button(route, '作为既有项目导入')!
    expect(document.activeElement).toBe(importAction)

    await click(importAction)
    await settle(150)
    expect(el!.querySelector('[data-wizard]')?.getAttribute('data-wizard-mode')).toBe('import')
    expect(currentStep(el!)).toBe('dir')
    expect(el!.textContent).toContain('/repo/plain-folder')
  })

  it('keymap 注册 importProject（mod+shift+O）与预检放弃等待 cancelImportPreflight，撤除 cancelImportInit 且不绑裸 Escape（DSPEC-18-FU2 #1）', () => {
    expect(bindingFor('importProject')).toBe('mod+shift+O')
    expect(bindingFor('cancelImportPreflight')).toBe('')
    expect(ACTIONS.some((a) => a.id === 'importProject')).toBe(true)
    expect(ACTIONS.some((a) => a.id === 'cancelImportPreflight')).toBe(true)
    expect(ACTIONS.some((a) => (a.id as string) === 'cancelImportInit')).toBe(false)
  })
})

describe('导入预检三档呈现、R3 CreateInterrupted 与 R5 竞态丢弃（E10b §1 / §4）', () => {
  beforeEach(async () => {
    localStorage.clear()
    await i18n.changeLanguage('en')
    vi.spyOn(dirPicker, 'available').mockReturnValue(true)
    vi.spyOn(api, 'listRoleTemplates').mockResolvedValue(SAMPLE_ROLES)
    vi.spyOn(api, 'presetPacks').mockResolvedValue([])
    vi.spyOn(api, 'listProviders').mockResolvedValue(readyDoc)
    vi.spyOn(api, 'draftFlow').mockResolvedValue(SAMPLE_PACK)
  })

  afterEach(async () => {
    await unmount()
    document.body.replaceChildren()
    localStorage.clear()
    resetBinding('cancelImportPreflight')
    vi.restoreAllMocks()
  })

  it('档位 A 可继续警告（symlink 别名 / 外层 Git 根 / 空 .hexagon / 未提交改动保留）不阻断下一步，默认名取 canonical path 末段', async () => {
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({
      canonical_dir: '/real/workspace/actual-name',
      git_root: '/real/workspace',
      dirty: true,
      hexagon_state: 'empty',
      instructions: null,
      import_status: 'ready',
      import_warnings: ['dirty_git', 'missing_instructions', 'alias_path', 'git_root_outside_selection'],
    }))
    const el = await renderWizard({ mode: 'import', dir: '/links/alias-link' })

    expect(currentStep(el)).toBe('dir')
    expect(el.querySelector('[data-import-alias]')?.textContent).toContain('/real/workspace/actual-name')
    expect(el.querySelector('[data-import-outer-git]')?.textContent).toContain('/real/workspace')
    expect(el.querySelector('[data-import-tier="warning"]')).not.toBeNull()
    expect(el.textContent).toContain('Uncommitted changes detected')
    expect(el.textContent).not.toMatch(/\bdirty repo\b/i)
    const nameInput = el.querySelector('input[aria-label="Project name"]') as HTMLInputElement
    expect(nameInput.value).toBe('actual-name')
    expect(isOff(nextBtn(el))).toBe(false)
  })

  it('档位 B 非 Git 目录必须显式选择：未选禁下一步；选初始化需非空分支名；选暂不初始化禁下一步', async () => {
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({
      is_git: false,
      git_root: null,
      canonical_dir: '/repo/nogit',
      import_status: 'needs_git_init',
      import_warnings: ['missing_instructions'],
    }))
    const el = await renderWizard({ mode: 'import', dir: '/repo/nogit' })

    expect(currentStep(el)).toBe('dir')
    const choiceCard = el.querySelector('[data-import-tier="choice"]')!
    expect(choiceCard).not.toBeNull()
    expect(choiceCard.querySelector('[role="radiogroup"]')).not.toBeNull()
    expect(isOff(nextBtn(el))).toBe(true)

    // 选择「暂不初始化」：仍不可继续
    await click(choiceCard.querySelector('[data-git-choice="repick"] [role="radio"]'))
    expect(isOff(nextBtn(el))).toBe(true)

    // 选择「初始化 Git 后导入」：默认分支 main，允许继续
    await click(choiceCard.querySelector('[data-git-choice="init"] [role="radio"]'))
    const branchInput = el.querySelector('[data-import-git-branch]') as HTMLInputElement
    expect(branchInput.value).toBe('main')
    expect(isOff(nextBtn(el))).toBe(false)

    // 清空分支名：阻断下一步，防止触发后端 MissingGitBranch
    await act(async () => { setInput(branchInput, '   ') })
    expect(isOff(nextBtn(el))).toBe(true)

    await act(async () => { setInput(branchInput, 'develop') })
    expect(isOff(nextBtn(el))).toBe(false)
  })

  it('特例：已有 .hexagon/state.db 渲染强调色路由卡而非红错，禁下一步并可直接打开', async () => {
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({
      has_workbench: true,
      hexagon_state: 'ready',
      canonical_dir: '/repo/already',
      import_status: 'open_existing',
    }))
    const openSpy = vi.spyOn(api, 'openRecent').mockResolvedValue(undefined)
    const el = await renderWizard({ mode: 'import', dir: '/repo/already' })

    const card = el.querySelector('[data-import-tier="open_existing"]')!
    expect(card).not.toBeNull()
    expect(card.getAttribute('role')).not.toBe('alert')
    expect(isOff(nextBtn(el))).toBe(true)

    await click(button(card, 'Open this project'))
    expect(openSpy).toHaveBeenCalledWith('/repo/already')
  })

  it('档位 C 阻断与 R3/P2-1 硬约束（E10b）：CreateInterrupted 行动栏仅 2 按钮（primary 重新预检 + ghost 重选），复制锁路径为 A1 default xs 与 CodeChip 同行于手动指引内且可复制', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })
    const toastSpy = vi.spyOn(useUiStore.getState(), 'pushToast')
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({
      hexagon_state: 'interrupted',
      canonical_dir: '/repo/locked-proj',
      import_status: 'blocked',
      import_blocker: 'create_interrupted',
    }))
    const el = await renderWizard({ mode: 'import', dir: '/repo/locked-proj' })

    expect(isOff(nextBtn(el))).toBe(true)
    const recovery = el.querySelector('[data-import-recovery="create_interrupted"]')!
    expect(recovery).not.toBeNull()
    expect(recovery.getAttribute('role')).toBe('alert')
    expect(recovery.textContent).toContain('Previous import was interrupted')
    expect(recovery.textContent).not.toMatch(/overwrite/i)

    // 底部行动栏严格只保留 2 个动作：primary 重新预检 + ghost 重新选择文件夹
    const actionBar = recovery.querySelector('[data-import-recovery-actions]')!
    const actionBtns = [...actionBar.querySelectorAll('button')]
    expect(actionBtns).toHaveLength(2)
    expect(actionBtns[0].dataset.variant).toBe('primary')
    expect(actionBtns[0].textContent).toContain('Check again')
    expect(actionBtns[1].dataset.variant).toBe('ghost')
    expect(actionBtns[1].textContent).toContain('Choose another folder')
    expect(actionBar.querySelector('[data-copy-lock-path]')).toBeNull()

    // 手动指引区（A8 inset）内：锁路径 CodeChip 与 A1 default xs 复制锁路径按钮同行排布
    const guide = recovery.querySelector('[data-interrupted-guide]')!
    expect(guide).not.toBeNull()
    const lockRow = guide.querySelector('[data-lock-path-row]')!
    expect(lockRow).not.toBeNull()
    const chip = lockRow.querySelector('[data-slot="code-chip"]')!
    expect(chip).not.toBeNull()
    expect(chip.textContent).toBe('/repo/locked-proj/.hexagon/create.lock')
    const copyBtn = lockRow.querySelector('[data-copy-lock-path]') as HTMLButtonElement
    expect(copyBtn).not.toBeNull()
    expect(copyBtn.dataset.variant).toBe('default')
    expect(copyBtn.dataset.size).toBe('xs')
    expect(copyBtn.textContent).toContain('Copy lock file path')

    await click(copyBtn)
    expect(writeText).toHaveBeenCalledWith('/repo/locked-proj/.hexagon/create.lock')
    expect(toastSpy).toHaveBeenCalledWith('Lock file path copied to clipboard', 'ok')
  })

  it('初始化失败返回 create_interrupted 时，错误恢复页同样按 E10b 渲染 2 按钮行动栏 + 指引内 A1 default xs 同行复制按钮（P2-1）', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({
      canonical_dir: '/repo/race-locked',
      import_status: 'ready',
    }))
    vi.spyOn(api, 'createProject').mockRejectedValue({
      code: 'create_interrupted',
      message: 'create lock held',
    })
    const el = await renderWizard({ mode: 'import', dir: '/repo/race-locked' })
    await advance(el, 'confirm')
    await click(button(el, 'Confirm import'))
    await settle(50)

    const recovery = el.querySelector('[data-import-recovery="create_interrupted"]')!
    expect(recovery).not.toBeNull()
    const actionBtns = [...recovery.querySelectorAll<HTMLButtonElement>('[data-import-recovery-actions] button')]
    expect(actionBtns).toHaveLength(2)
    expect(actionBtns[0].dataset.variant).toBe('primary')
    expect(actionBtns[1].dataset.variant).toBe('ghost')

    const lockRow = recovery.querySelector('[data-interrupted-guide] [data-lock-path-row]')!
    expect(lockRow.querySelector('[data-slot="code-chip"]')?.textContent).toBe('/repo/race-locked/.hexagon/create.lock')
    const copyBtn = lockRow.querySelector('[data-copy-lock-path]') as HTMLButtonElement
    expect(copyBtn.dataset.variant).toBe('default')
    expect(copyBtn.dataset.size).toBe('xs')
    await click(copyBtn)
    expect(writeText).toHaveBeenCalledWith('/repo/race-locked/.hexagon/create.lock')
  })

  it('档位 C 阻断：hexagon_conflict / hexagon_corrupt 严禁提供覆盖导入按钮', async () => {
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({
      hexagon_state: 'corrupt',
      canonical_dir: '/repo/corrupt-proj',
      import_status: 'blocked',
      import_blocker: 'hexagon_corrupt',
    }))
    const el = await renderWizard({ mode: 'import', dir: '/repo/corrupt-proj' })

    expect(isOff(nextBtn(el))).toBe(true)
    const recovery = el.querySelector('[data-import-recovery="hexagon_corrupt"]')!
    expect(recovery).not.toBeNull()
    expect(recovery.textContent).toContain('/repo/corrupt-proj/.hexagon')
    const buttons = [...recovery.querySelectorAll('button')].map((b) => b.textContent ?? '')
    expect(buttons.some((label) => /overwrite/i.test(label))).toBe(false)
  })

  it('R5 硬约束：inspect_dir 慢请求点击「放弃等待」后展示诚实文案；迟到旧响应返回被严格丢弃', async () => {
    const slow = deferred<DirReport>()
    vi.spyOn(api, 'inspectDir').mockReturnValue(slow.promise)
    const el = await renderWizard({ mode: 'import', dir: '/repo/huge-git' })

    expect(el.querySelector('[data-preflight-loading]')?.getAttribute('aria-busy')).toBe('true')
    expect(isOff(nextBtn(el))).toBe(true)

    // 裸 Escape 绝不触发放弃等待（accessibility §5）
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(el.querySelector('[data-preflight-loading]')).not.toBeNull()

    // 自定义键位（cancelImportPreflight）可以触发放弃等待；测试前先验证未绑定前不会误触
    setBinding('cancelImportPreflight', 'alt+mod+k')
    await act(async () => {
      const mac = /Mac|iPhone|iPad/.test(navigator.userAgent)
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', code: 'KeyK', altKey: true, metaKey: mac, ctrlKey: !mac, bubbles: true }))
    })
    const abandoned = el.querySelector('[data-preflight-abandoned]')!
    expect(abandoned).not.toBeNull()
    expect(abandoned.textContent).toContain('Stopped waiting')
    expect(abandoned.textContent).not.toMatch(/killed|terminated/i)
    expect(isOff(nextBtn(el))).toBe(true)

    // 迟到的旧 inspect_dir 响应返回：必须被 epoch 严格丢弃，绝不污染界面
    await act(async () => {
      slow.resolve(report({ canonical_dir: '/repo/huge-git', import_status: 'ready' }))
      await Promise.resolve()
    })
    await settle(50)
    expect(el.querySelector('[data-preflight-abandoned]')).not.toBeNull()
    expect(el.querySelector('[data-import-checklist]')).toBeNull()
    expect(isOff(nextBtn(el))).toBe(true)
  })

  it('R5 硬约束：切换目录时，前一个目录迟到的 inspect_dir 响应被严格丢弃，不覆盖新目录预检结果', async () => {
    const first = deferred<DirReport>()
    const second = deferred<DirReport>()
    const inspectSpy = vi.spyOn(api, 'inspectDir').mockImplementation((dir) =>
      dir === '/repo/first' ? first.promise : second.promise,
    )
    vi.spyOn(dirPicker, 'pick').mockResolvedValue('/repo/second')

    const el = await renderWizard({ mode: 'import', dir: '/repo/first' })
    expect(inspectSpy).toHaveBeenCalledWith('/repo/first')

    // 重选为第二个目录（未等第一个返回）
    await click(el.querySelector('[data-import-repick]'))
    await settle(50)
    expect(inspectSpy).toHaveBeenCalledWith('/repo/second')

    // 第二个目录先完成（阻断态）
    await act(async () => {
      second.resolve(report({
        exists: false,
        path_kind: 'missing',
        canonical_dir: null,
        import_status: 'blocked',
        import_blocker: 'missing',
      }))
      await Promise.resolve()
    })
    await settle(50)
    expect(el.querySelector('[data-import-recovery="missing"]')).not.toBeNull()

    // 第一个目录的旧响应此时才迟到返回（ready）——绝不能覆盖第二个目录的阻断态！
    await act(async () => {
      first.resolve(report({ canonical_dir: '/repo/first', import_status: 'ready' }))
      await Promise.resolve()
    })
    await settle(50)
    expect(el.querySelector('[data-import-recovery="missing"]')).not.toBeNull()
    expect(isOff(nextBtn(el))).toBe(true)
  })
})

describe('向导导入模式分化、写盘承诺清单、ImportWritesInstructions 硬约束与创建=提交点（DSPEC-18-FU2）', () => {
  beforeEach(async () => {
    localStorage.clear()
    await i18n.changeLanguage('en')
    vi.spyOn(dirPicker, 'available').mockReturnValue(true)
    vi.spyOn(api, 'listRoleTemplates').mockResolvedValue(SAMPLE_ROLES)
    vi.spyOn(api, 'presetPacks').mockResolvedValue([])
    vi.spyOn(api, 'listProviders').mockResolvedValue(readyDoc)
    vi.spyOn(api, 'draftFlow').mockResolvedValue(SAMPLE_PACK)
  })

  afterEach(async () => {
    await unmount()
    document.body.replaceChildren()
    localStorage.clear()
    vi.restoreAllMocks()
  })

  it('导入模式简报可选；即使填写了简报，调用 createProject 时 agentsMd 仍恒为 null，并携带 mode=import 与显式 gitBranch', async () => {
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({
      is_git: false,
      git_root: null,
      instructions: null,
      canonical_dir: '/repo/no-instructions',
      import_status: 'needs_git_init',
      import_warnings: ['missing_instructions'],
    }))
    const createSpy = vi.spyOn(api, 'createProject').mockResolvedValue(undefined)
    const el = await renderWizard({ mode: 'import', dir: '/repo/no-instructions' })

    // 显式选择初始化 Git 并设定分支名 release-1
    await click(el.querySelector('[data-git-choice="init"] [role="radio"]'))
    const branchInput = el.querySelector('[data-import-git-branch]') as HTMLInputElement
    await act(async () => { setInput(branchInput, 'release-1') })

    // 进 ③ 项目说明步：简报留空也允许下一步，绝不出「生成 AGENTS.md」复选框
    await click(nextBtn(el))
    expect(currentStep(el)).toBe('brief')
    expect(el.querySelector('[data-gen-agents]')).toBeNull()
    expect(isOff(nextBtn(el))).toBe(false)

    // 即使填写了可选简报，也绝不能传为 agentsMd
    const briefBox = el.querySelector('[data-import-brief-input]') as HTMLTextAreaElement
    await act(async () => { setTextArea(briefBox, 'Focus on API reliability first') })

    await advance(el, 'confirm')

    // 核对写盘承诺清单三问（E10b §2）
    const commitment = el.querySelector('[data-write-commitment]')!
    expect(commitment).not.toBeNull()
    expect(commitment.querySelector('[data-commitment-section="write"]')?.textContent).toContain('/repo/no-instructions/.hexagon/')
    expect(commitment.querySelector('[data-commitment-git-init]')?.textContent).toContain('release-1')
    expect(commitment.querySelector('[data-commitment-section="untouched"]')?.textContent).toContain('Zero user-content writes')
    expect(commitment.querySelector('[data-commitment-section="commands"]')?.textContent).toContain('No automatic commands')

    const confirmBtn = button(el, 'Confirm import')!
    expect(confirmBtn.getAttribute('aria-describedby')).toBe('import-commitment-summary')
    await click(confirmBtn)
    await settle(50)

    expect(createSpy).toHaveBeenCalledOnce()
    const sentOpts = createSpy.mock.calls[0][0]
    expect(sentOpts.mode).toBe('import')
    expect(sentOpts.initGit).toBe(true)
    expect(sentOpts.gitBranch).toBe('release-1')
    expect(sentOpts.agentsMd).toBeNull()
  })

  it('P2-2：已有说明文件时可选简报补充默认折叠 → 展开显示仅用于团队/流程起草、不起草 AGENTS.md 提示 → 填写后衔接至角色/流程草稿且 createProject 绝不传 agentsMd', async () => {
    await i18n.changeLanguage('zh-CN')
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({
      is_git: true,
      instructions: 'AGENTS.md',
      canonical_dir: '/repo/with-agents',
      import_status: 'ready',
      import_warnings: [],
    }))
    vi.spyOn(api, 'readInstructionFile').mockResolvedValue('# Existing AGENTS\nKeep core contracts stable.')
    const draftRolesSpy = vi.spyOn(api, 'draftRoleDefs').mockResolvedValue([
      { name: '项目经理', duty: '统筹计费结算重构', globs: [] },
    ])
    const draftFlowSpy = vi.spyOn(api, 'draftFlow').mockResolvedValue(SAMPLE_PACK)
    const createSpy = vi.spyOn(api, 'createProject').mockResolvedValue(undefined)

    const el = await renderWizard({ mode: 'import', dir: '/repo/with-agents' })
    await click(button(el, '下一步'))
    await settle(50)
    expect(currentStep(el)).toBe('brief')

    // 1. 保留已有说明文件检测展示（零写入承诺不变）
    expect(el.textContent).toContain('AGENTS.md')
    expect(el.textContent).toContain('原样保留并只读引用')

    // 2. 可选简报补充默认折叠（含 aria-expanded / aria-controls）
    const toggle = el.querySelector('[data-import-brief-supplement-toggle]') as HTMLButtonElement
    expect(toggle).not.toBeNull()
    expect(toggle.getAttribute('aria-expanded')).toBe('false')
    expect(toggle.getAttribute('aria-controls')).toBe('import-brief-supplement-panel')
    expect(el.querySelector('[data-import-brief-supplement-panel]')).toBeNull()
    expect(el.querySelector('[data-import-brief-input]')).toBeNull()

    // 3. 展开后可见明确说明（仅用于团队/流程起草，不会修改或起草 AGENTS.md 本体）
    await click(toggle)
    expect(toggle.getAttribute('aria-expanded')).toBe('true')
    const panel = el.querySelector('#import-brief-supplement-panel') as HTMLElement
    expect(panel).not.toBeNull()
    expect(panel.textContent).toContain('仅用于起草团队与流程')
    expect(panel.textContent).toContain('不会修改 AGENTS.md，也不会起草 AGENTS.md 本体')

    // 4. 填写补充内容，并在角色起草、流程起草与最终创建中核对数据衔接与零写入边界
    const input = panel.querySelector('[data-import-brief-input]') as HTMLTextAreaElement
    expect(input).not.toBeNull()
    await act(async () => { setTextArea(input, '本次重点重构计费结算模块') })

    // 进 ④ 角色步并触发 AI 起草职责：断言合并传入已有说明文件与补充内容
    await click(button(el, '下一步'))
    await settle(50)
    expect(currentStep(el)).toBe('roles')
    const aiDraftBtn = button(el, 'AI 起草职责')
    expect(aiDraftBtn).toBeTruthy()
    await click(aiDraftBtn)
    await settle(50)
    expect(draftRolesSpy).toHaveBeenCalledOnce()
    expect(draftRolesSpy.mock.calls[0][0]).toContain('Keep core contracts stable.')
    expect(draftRolesSpy.mock.calls[0][0]).toContain('本次重点重构计费结算模块')

    // 进 ⑤ 流程步 → ⑦ 确认导入步：断言 draftFlow 收到补充内容
    for (let i = 0; i < 10 && currentStep(el) !== 'confirm'; i++) {
      await click(button(el, '下一步'))
      await settle(50)
    }
    expect(currentStep(el)).toBe('confirm')
    expect(draftFlowSpy).toHaveBeenCalled()
    const flowPrompt = draftFlowSpy.mock.calls[0][0]
    expect(flowPrompt).toContain('Keep core contracts stable.')
    expect(flowPrompt).toContain('本次重点重构计费结算模块')

    // 确认导入：严格守住 ImportWritesInstructions，绝不传 agentsMd
    await click(button(el, '确认导入'))
    await settle(50)
    expect(createSpy).toHaveBeenCalledOnce()
    expect(createSpy.mock.calls[0][0].mode).toBe('import')
    expect(createSpy.mock.calls[0][0].agentsMd).toBeNull()
  })

  it('创建=提交点（P1-2/P1-3 & DSPEC-18-FU2 #2-#4）：无放弃等待/取消出口、Esc 不中断、role="status"+aria-busy="true" 播报、步骤轨与上一步全程锁定、成功直入工作台', async () => {
    await i18n.changeLanguage('zh-CN')
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({
      canonical_dir: '/repo/commit-point',
      import_status: 'ready',
    }))
    const pendingCreate = deferred<void>()
    vi.spyOn(api, 'createProject').mockImplementation((_opts, onStep) => {
      onStep?.('check_dir')
      return pendingCreate.promise
    })
    setBinding('cancelImportPreflight', 'alt+mod+k')
    const onDone = vi.fn()
    const el = document.createElement('div')
    document.body.appendChild(el)
    const root = createRoot(el)
    const { Wizard } = await import('./components/Wizard')
    await act(async () => {
      root.render(<TooltipProvider><Wizard onDone={onDone} seed={{ mode: 'import', dir: '/repo/commit-point' }} /></TooltipProvider>)
      await new Promise((r) => setTimeout(r, 250))
    })

    // 逐步推进至确认导入步（zh-CN 按钮文案）
    for (let i = 0; i < 10 && currentStep(el) !== 'confirm'; i++) {
      await click(button(el, '下一步'))
      await settle(50)
    }
    expect(currentStep(el)).toBe('confirm')
    await click(button(el, '确认导入'))
    await settle(50)

    // 1. 创建期无放弃等待/取消按钮出口
    const progress = el.querySelector('[data-create-progress]') as HTMLElement
    expect(progress).not.toBeNull()
    expect(el.querySelector('[data-abandon-import]')).toBeNull()
    expect([...progress.querySelectorAll('button')]).toHaveLength(0)

    // 2. 无障碍属性与诚实文案播报（DSPEC-18-FU2 #3）
    expect(progress.getAttribute('role')).toBe('status')
    expect(progress.getAttribute('aria-busy')).toBe('true')
    expect(progress.textContent).toContain('正在创建项目，通常只需几秒')

    // 3. 步骤轨与「上一步」全程锁定不可交互（DSPEC-18-FU2 #4）
    expect(el.querySelectorAll('nav ol button')).toHaveLength(0)
    const back = button(el, '上一步')!
    expect(back).not.toBeNull()
    expect(isOff(back)).toBe(true)
    await act(async () => { back.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(currentStep(el)).toBe('confirm')

    // 4. Esc 与预检快捷键在创建期均不中断提交点（DSPEC-18-FU2 #2）
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      const mac = /Mac|iPhone|iPad/.test(navigator.userAgent)
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', code: 'KeyK', altKey: true, metaKey: mac, ctrlKey: !mac, bubbles: true }))
    })
    expect(el.querySelector('[data-create-progress]')?.getAttribute('aria-busy')).toBe('true')
    expect(currentStep(el)).toBe('confirm')
    expect(onDone).not.toHaveBeenCalled()

    // 5. 成功返回后直接进入工作台并清除草稿
    await act(async () => {
      pendingCreate.resolve(undefined)
      await Promise.resolve()
    })
    await settle(50)
    expect(onDone).toHaveBeenCalledOnce()
    expect(localStorage.getItem('hexagon.wizard')).toBeNull()

    resetBinding('cancelImportPreflight')
    await act(async () => { root.unmount() })
    el.remove()
  })

  it('初始化失败（rollback_incomplete 且 .git 已建）展示残留路径、.git 保留提示与如实回滚边界说明，不透出裸 Rust Debug 文本（DSPEC-18-FU2 #5）', async () => {
    await i18n.changeLanguage('zh-CN')
    vi.spyOn(api, 'inspectDir').mockResolvedValue(report({
      is_git: false,
      git_root: null,
      canonical_dir: '/repo/fail-rollback',
      import_status: 'needs_git_init',
    }))
    vi.spyOn(api, 'createProject').mockImplementation((_opts, onStep) => {
      onStep?.('check_dir')
      onStep?.('git')
      return Promise.reject({
        code: 'rollback_incomplete',
        message: '初始化失败且回滚不完整: Os { code: 13 }; 残留: /repo/fail-rollback/.hexagon/state.db',
      })
    })
    const el = await renderWizard({ mode: 'import', dir: '/repo/fail-rollback' })
    await click(el.querySelector('[data-git-choice="init"] [role="radio"]'))
    for (let i = 0; i < 10 && currentStep(el) !== 'confirm'; i++) {
      await click(button(el, '下一步'))
      await settle(50)
    }
    await click(button(el, '确认导入'))
    await settle(50)

    const recovery = el.querySelector('[data-import-recovery="rollback_incomplete"]')!
    expect(recovery).not.toBeNull()
    expect(recovery.querySelector('[data-rollback-residue]')?.textContent).toContain('/repo/fail-rollback/.hexagon/state.db')
    expect(recovery.querySelector('[data-git-retained-note]')).not.toBeNull()
    // DSPEC-18-FU2 #5：如实描述回滚边界（既不夸大也不隐瞒）
    const boundary = recovery.querySelector('[data-rollback-boundary-note]')!
    expect(boundary).not.toBeNull()
    expect(boundary.textContent).toContain('后端会尽可能回滚本次新建的 .hexagon（不会删除既有的 .hexagon 与用户显式选择创建的 .git）')
    // 失败后不再显示「正在创建项目」状态行
    expect(el.querySelector('[data-create-progress-note]')).toBeNull()
    // 主视图严禁透出裸 Rust Debug
    expect(recovery.textContent).not.toContain('Os { code: 13 }')
  })
})

describe('已打开项目进入导入离开守卫 & 导入后第一屏开场分析状态（SPEC-18 §7.1 #4 / §11 / C13）', () => {
  afterEach(() => {
    document.body.innerHTML = ''
    useUiStore.setState({ intakeDraft: false, intakeRunning: false, fileEdits: {}, projectRoot: null })
    vi.restoreAllMocks()
  })

  it('leaveProjectToImport：存在未保存编辑且用户取消时，不关闭当前项目也不触发回调', async () => {
    const closeSpy = vi.spyOn(api, 'closeProject').mockResolvedValue(undefined)
    const confirmMock = vi.fn().mockResolvedValue(false)
    useUiStore.setState({
      fileEdits: { 'a.ts': { dirty: true, content: 'x', base: 'y', rev: '1' } as never },
      confirmFileEdits: confirmMock,
    })
    const onLeft = vi.fn()
    const left = await leaveProjectToImport(onLeft)
    expect(left).toBe(false)
    expect(confirmMock).toHaveBeenCalledOnce()
    expect(closeSpy).not.toHaveBeenCalled()
    expect(onLeft).not.toHaveBeenCalled()
  })

  it('leaveProjectToImport：确认离开且无阻塞电脑动作时调用 closeProject 并触发回调', async () => {
    const closeSpy = vi.spyOn(api, 'closeProject').mockResolvedValue(undefined)
    vi.spyOn(api, 'desktopStatus').mockResolvedValue({ busy: false, active_project: null, project_root: '/p' } as never)
    useUiStore.setState({ fileEdits: {} })
    const onLeft = vi.fn()
    const left = await leaveProjectToImport(onLeft)
    expect(left).toBe(true)
    expect(closeSpy).toHaveBeenCalledOnce()
    expect(onLeft).toHaveBeenCalledOnce()
  })

  it('导入后第一屏：开场分析进行中显示像素格加载态；结束后若无草案不占位；有草案带未落盘标记', async () => {
    await i18n.changeLanguage('zh-CN')
    useUiStore.setState({ intakeDraft: false, intakeRunning: true, projectRoot: '/repo/imported' })
    const { el, root } = await renderNode(<IntakeCard />)
    const loading = el.querySelector('[data-testid="intake-loading"]')!
    expect(loading).not.toBeNull()
    expect(loading.getAttribute('role')).toBe('status')
    expect(loading.getAttribute('aria-busy')).toBe('true')
    expect(loading.textContent).toContain('正在分析仓库')

    // 已有 AGENTS.md 时分析结束无草案：不出草案卡
    await act(async () => { useUiStore.setState({ intakeRunning: false, intakeDraft: false }) })
    expect(el.querySelector('[data-testid="intake-loading"]')).toBeNull()
    expect(el.querySelector('[data-testid="intake-card"]')).toBeNull()

    // 无说明文件生成待确认草案：头部明确标注「未落盘」
    vi.spyOn(api, 'intakeDraft').mockResolvedValue('# Imported Repo\n')
    await act(async () => { useUiStore.setState({ intakeDraft: true }) })
    await settle(50)
    const card = el.querySelector('[data-testid="intake-card"]')!
    expect(card).not.toBeNull()
    expect(card.textContent).toContain('未落盘')

    await act(async () => { root.unmount() })
    el.remove()
  })
})
