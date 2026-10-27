import { describe, expect, it, beforeEach, vi, afterEach } from 'vitest'
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { ComputerTaskReadiness } from './components/ComputerTaskReadiness'
import { Composer } from './components/Composer'
import { FileTree } from './components/FileTree'
import { TooltipProvider } from './components/ui/tooltip'
import { atomicDeletion, findAtoms, pathTokenText } from './composerAtoms'
import { addComposerPaths } from './composerFill'
import { hitsZone } from './components/DropOverlay'
import i18n from './i18n'
import { useUiStore } from './store'
import { api } from './api'
import type { TeamRow } from './gen/TeamRow'
import type { RepoEntry } from './gen/RepoEntry'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const member = (role: string, status: 'active' | 'sleeping' = 'active'): TeamRow =>
  ({ id: `id-${role}`, role, model_slot: 'chat', status, avatar_hash: null, avatar_override: false, model: null, duty: null, superior: null })

async function render(node: React.ReactNode) {
  const el = document.createElement('div')
  document.body.appendChild(el)
  const root = createRoot(el)
  // 票 09（D14）：文件树树头换成带 tooltip 的 IconButton，需要 TooltipProvider
  await act(async () => { root.render(<TooltipProvider>{node}</TooltipProvider>) })
  return { el, root }
}

async function sendText(el: HTMLElement, body: string) {
  const ta = el.querySelector('textarea')!
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!
    setter.call(ta, body)
    ta.dispatchEvent(new Event('input', { bubbles: true }))
  })
  // Enter=发送（placeholder 承诺的键位）；Shift+Enter 才是换行
  await act(async () => {
    ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
  })
}

// 票 09：派活在核内（send_message → route）。界面再 dispatch 会双发，
// 也会把 L0/L1 的角色点名闸重写掉。这里只钉「界面不自己派」。
describe('Composer 发送不在界面里派活（票 09）', () => {
  beforeEach(() => {
    useUiStore.setState({
      mode: 'pack',
      fastRole: null,
      team: [member('产品策划'), member('后端'), member('UX', 'sleeping')],
      pending: [],
      timeline: [],
    })
  })
  afterEach(() => vi.restoreAllMocks())

  it('@花名册角色只送原文，界面不 dispatch', async () => {
    const sendSpy = vi.spyOn(api, 'sendMessage')
    const dispSpy = vi.spyOn(api, 'dispatch')
    const { el, root } = await render(<Composer />)
    await sendText(el, '@产品策划 @后端 把首页骨架搭出来')
    expect(sendSpy).toHaveBeenCalledWith('@产品策划 @后端 把首页骨架搭出来', [])
    expect(dispSpy).not.toHaveBeenCalled()
    root.unmount()
  })

  it('同一角色重复 @ 也不在界面派活', async () => {
    const dispSpy = vi.spyOn(api, 'dispatch')
    const { el, root } = await render(<Composer />)
    await sendText(el, '@产品策划 写范围 @产品策划 别忘了验收标准')
    expect(dispSpy).not.toHaveBeenCalled()
    root.unmount()
  })

  // 没点名的派活在核内封闭选择。界面不重写这道选择。
  it('无 mention 的消息界面不派活（封闭选择在核内）', async () => {
    const sendSpy = vi.spyOn(api, 'sendMessage')
    const dispSpy = vi.spyOn(api, 'dispatch')
    const { el, root } = await render(<Composer />)
    await sendText(el, '先别动，等我确认范围')
    expect(sendSpy).toHaveBeenCalledTimes(1)
    expect(dispSpy).not.toHaveBeenCalled()
    root.unmount()
  })

  it('@ 非花名册名字不派活（拼错的角色名不误触回合）', async () => {
    const dispSpy = vi.spyOn(api, 'dispatch')
    const { el, root } = await render(<Composer />)
    await sendText(el, '@不存在的人 干活')
    expect(dispSpy).not.toHaveBeenCalled()
    root.unmount()
  })

  it('fastpath 也不在界面预派通道角色', async () => {
    useUiStore.setState({ mode: 'fastpath', fastRole: '运维' })
    const sendSpy = vi.spyOn(api, 'sendMessage')
    const dispSpy = vi.spyOn(api, 'dispatch')
    const { el, root } = await render(<Composer />)
    await sendText(el, '准备部署清单')
    expect(sendSpy).toHaveBeenCalledWith('准备部署清单', [])
    expect(dispSpy).not.toHaveBeenCalled()
    root.unmount()
  })

  // 有没有项目经理都一样：界面不派，核内决定接话人。
  it('fastpath 且有项目经理时，无点名的消息不预派通道角色', async () => {
    useUiStore.setState({
      mode: 'fastpath',
      fastRole: '运维',
      team: [member('运维'), member('项目经理')],
    })
    const dispSpy = vi.spyOn(api, 'dispatch')
    const { el, root } = await render(<Composer />)
    await sendText(el, '准备部署清单')
    expect(dispSpy).not.toHaveBeenCalled()
    root.unmount()
  })
})

// 票 03：图片附件——粘贴/拖拽 → chip → send/dispatch 带 AttachRef
const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3])
const imgFile = (name = 'shot.png', size?: number) => {
  const f = new File([size ? new Uint8Array(size) : PNG], name, { type: 'image/png' })
  return f
}

function pasteEvent(el: HTMLElement, files: File[]) {
  const ta = el.querySelector('textarea')!
  const e = new Event('paste', { bubbles: true }) as ClipboardEvent
  Object.defineProperty(e, 'clipboardData', { value: { files } })
  return act(async () => { ta.dispatchEvent(e) })
}

describe('Composer 图片附件（票 03）', () => {
  beforeEach(() => {
    useUiStore.setState({
      mode: 'fastpath', fastRole: '运维',
      team: [member('运维')], pending: [], timeline: [],
    })
  })
  afterEach(() => vi.restoreAllMocks())

  it('粘贴图片 → stage + chip 渲染 → send 带 AttachRef', async () => {
    const stageSpy = vi.spyOn(api, 'stageAttachment').mockResolvedValue({
      media_type: 'image/png', path: '.hexagon/inbox/att-1-x.png', bytes: 11, name: 'shot.png',
    })
    const sendSpy = vi.spyOn(api, 'sendMessage')
    const dispSpy = vi.spyOn(api, 'dispatch')
    const { el, root } = await render(<Composer />)
    await pasteEvent(el, [imgFile()])
    expect(stageSpy).toHaveBeenCalledWith('shot.png', expect.any(Uint8Array))
    expect(el.querySelector('.attach-chip')).toBeTruthy()
    await sendText(el, '看这个截图')
    expect(sendSpy).toHaveBeenCalledWith('看这个截图', [
      expect.objectContaining({ path: '.hexagon/inbox/att-1-x.png' }),
    ])
    // 票 09：通道角色由核内接，界面不 dispatch。附件跟 sendMessage 走。
    expect(dispSpy).not.toHaveBeenCalled()
    root.unmount()
  })

  it('chip 移除 → discard_attachments + 不随消息发送', async () => {
    vi.spyOn(api, 'stageAttachment').mockResolvedValue({
      media_type: 'image/png', path: '.hexagon/inbox/att-2-x.png', bytes: 11, name: 'shot.png',
    })
    const discardSpy = vi.spyOn(api, 'discardAttachments')
    const sendSpy = vi.spyOn(api, 'sendMessage')
    const { el, root } = await render(<Composer />)
    await pasteEvent(el, [imgFile()])
    expect(el.querySelector('.attach-chip')).toBeTruthy()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('.attach-remove')!.click()
    })
    expect(discardSpy).toHaveBeenCalledWith([
      expect.objectContaining({ path: '.hexagon/inbox/att-2-x.png' }),
    ])
    expect(el.querySelector('.attach-chip')).toBeFalsy()
    await sendText(el, '不带图')
    expect(sendSpy).toHaveBeenCalledWith('不带图', [])
    root.unmount()
  })

  // ADR 0103（2026-10-26 负责人裁决「图片不限额」）：暂存不再拦 >5MB / 第 5 张；
  // 发送时由 core attach_fit 降采样或降级为路径。前端只剩「不是图片」这一闸。
  it('前端只拦非图片；大图与第 5 张照常暂存', async () => {
    const stageSpy = vi.spyOn(api, 'stageAttachment').mockResolvedValue({
      media_type: 'image/png', path: '.hexagon/inbox/a.png', bytes: 11, name: 'x.png',
    })
    const toastSpy = vi.fn()
    useUiStore.setState({ pushToast: toastSpy })
    const { el, root } = await render(<Composer />)
    await pasteEvent(el, [new File(['hi'], 'a.txt', { type: 'text/plain' })])
    expect(stageSpy).not.toHaveBeenCalled()
    expect(toastSpy).toHaveBeenCalled()
    await pasteEvent(el, [imgFile('big.png', 5 * 1024 * 1024 + 1)])
    for (let i = 0; i < 4; i++) await pasteEvent(el, [imgFile(`s${i}.png`)])
    expect(stageSpy).toHaveBeenCalledTimes(5)
    root.unmount()
  })
})

// ADR 0103：「+」菜单 / 原生选择框 / 外部拖入同走 addPaths（components D1「加入分流」）。
describe('Composer 加入分流（ADR 0103）', () => {
  beforeEach(() => {
    useUiStore.setState({ mode: 'pack', fastRole: null, team: [], pending: [], timeline: [] })
  })
  afterEach(() => vi.restoreAllMocks())

  const add = (paths: string[]) => act(async () => {
    addComposerPaths(paths)
    await new Promise((r) => setTimeout(r, 0))
  })

  it('「+」打开两行菜单：添加文件或照片 / 添加文件夹', async () => {
    const { el, root } = await render(<Composer />)
    const trigger = el.querySelector<HTMLElement>('[data-composer-add]')!
    await act(async () => {
      trigger.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0, ctrlKey: false, pointerType: 'mouse' }))
    })
    const menu = document.querySelector('[data-composer-add-menu]')!
    const items = [...menu.querySelectorAll('[role=menuitem]')].map((n) => n.textContent)
    expect(items).toHaveLength(2)
    expect(items[0]).toContain(i18n.t('composer.attachFiles'))
    expect(items[1]).toContain(i18n.t('composer.attachFolder'))
    root.unmount()
  })

  it('图片成附件、路径成路径块，敏感路径只 toast', async () => {
    vi.spyOn(api, 'composerAddPaths').mockResolvedValue([
      { source: '/x/shot.png', outcome: { kind: 'image', preview: 'data:image/png;base64,AA',
        attach: { media_type: 'image/png', path: '.hexagon/inbox/shot.png', bytes: 2, name: 'shot.png' } } },
      { source: '/Users/me/My Docs', outcome: { kind: 'path', path: '~/My Docs/' } },
      { source: '/Users/me/.ssh', outcome: { kind: 'sensitive' } },
    ])
    const toastSpy = vi.fn()
    useUiStore.setState({ pushToast: toastSpy })
    const { el, root } = await render(<Composer />)
    await add(['/x/shot.png', '/Users/me/My Docs', '/Users/me/.ssh'])
    expect(el.querySelectorAll('.attach-chip')).toHaveLength(1)
    expect(el.querySelector('textarea')!.value).toContain('#"~/My Docs/"')
    expect(toastSpy).toHaveBeenCalledTimes(1)
    expect(JSON.stringify(toastSpy.mock.calls[0])).toContain('.ssh')
    root.unmount()
  })

  it('每条消息最多 20 个路径块，超出跳过并 toast', async () => {
    const paths = Array.from({ length: 22 }, (_, i) => `/p/f${i}.txt`)
    vi.spyOn(api, 'composerAddPaths').mockResolvedValue(
      paths.map((p) => ({ source: p, outcome: { kind: 'path' as const, path: p } })))
    const toastSpy = vi.fn()
    useUiStore.setState({ pushToast: toastSpy })
    const { el, root } = await render(<Composer />)
    await add(paths)
    const text = el.querySelector('textarea')!.value
    expect(findAtoms(text, new Set()).filter((a) => a.kind === 'path')).toHaveLength(20)
    expect(toastSpy).toHaveBeenCalled()
    root.unmount()
  })
})

describe('带空白的路径块（ADR 0103）', () => {
  it('pathTokenText 给含空白的路径加引号，findAtoms 认回去', () => {
    expect(pathTokenText('src/main.rs')).toBe('#src/main.rs')
    const tok = pathTokenText('~/My Docs/a b.pdf')
    expect(tok).toBe('#"~/My Docs/a b.pdf"')
    expect(findAtoms(`看 ${tok} `, new Set())).toEqual([
      { kind: 'path', value: '~/My Docs/a b.pdf', start: 2, end: 2 + tok.length },
    ])
  })
})

describe('拖放落点（ADR 0103 D1a）', () => {
  it('hitsZone 按物理像素换算后判落点', () => {
    const zone = document.createElement('main')
    zone.getBoundingClientRect = () => ({ left: 100, top: 50, right: 500, bottom: 450, width: 400, height: 400, x: 100, y: 50, toJSON: () => ({}) })
    expect(hitsZone(zone, { x: 400, y: 200 }, 2)).toBe(true)
    expect(hitsZone(zone, { x: 100, y: 200 }, 2)).toBe(false)
    expect(hitsZone(null, { x: 400, y: 200 }, 2)).toBe(false)
  })
})

// 票 10：点名 / 路径是原子块。正文仍是 @角色 / #路径（派活口径不变）；
// 空白收束后退格或删除一次去掉整块，不留残字。目录只是一条路径。
const ROLES = new Set(['产品策划', '后端', 'UX'])

async function setComposer(el: HTMLElement, body: string) {
  const ta = el.querySelector('textarea')!
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!
    setter.call(ta, body)
    ta.dispatchEvent(new Event('input', { bubbles: true }))
  })
  return ta
}

async function keyAt(ta: HTMLTextAreaElement, key: string, at: number) {
  await act(async () => {
    ta.setSelectionRange(at, at)
    ta.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }))
  })
}

// ui-redesign 票 07（components D2，ADR 0090）：弹层行换成「头像 + 粗名 + [实例]」/「图标 + 路径」，
// 行上不再印带 @ / # 前缀的整段 token；改按行上的 data-label（插入用的 token 文本）找行。
const popupRow = (el: HTMLElement, label: string) =>
  [...el.querySelectorAll<HTMLElement>('[role=option]')].find((n) => n.dataset.label === label)
function clickLabel(el: HTMLElement, label: string) {
  const node = popupRow(el, label)
  if (!node) throw new Error(`no popup row ${label}`)
  return act(async () => { node.click() })
}

describe('composerAtoms（票 10）', () => {
  it('空白收束的点名：退格一次不留残字，连同尾随空白', () => {
    const text = '@产品策划 '
    const atoms = findAtoms(text, ROLES)
    expect(atoms.map((a) => a.value)).toEqual(['产品策划'])
    expect(atomicDeletion(text, text.length, text.length, 'Backspace', atoms)).toEqual({ text: '', caret: 0 })
  })

  it('未收束的路径还在打，不升成块', () => {
    expect(findAtoms('#src/main.rs', ROLES)).toEqual([])
    expect(atomicDeletion('#src/main.rs', 12, 12, 'Backspace', [])).toBeNull()
  })

  it('目录是一条路径，值保留尾 /', () => {
    const atoms = findAtoms('看 #src/ ', ROLES)
    expect(atoms).toEqual([{ kind: 'path', value: 'src/', start: 2, end: 7 }])
  })

  it('光标在块中间或只选中残段，删除扩成整块', () => {
    const text = '@产品策划 你好'
    const atoms = findAtoms(text, ROLES)
    expect(atomicDeletion(text, 3, 3, 'Backspace', atoms)?.text).toBe('你好')
    expect(atomicDeletion(text, 3, 5, 'Backspace', atoms)?.text).toBe('你好')
    expect(atomicDeletion(text, 0, 0, 'Delete', atoms)?.text).toBe('你好')
  })

  it('连续两块只删光标打中的那一块', () => {
    const text = '@产品策划 @后端 '
    const atoms = findAtoms(text, ROLES)
    expect(atomicDeletion(text, text.length, text.length, 'Backspace', atoms)?.text).toBe('@产品策划 ')
  })

  it('非花名册 @ 不是点名块', () => {
    expect(findAtoms('@陌生人 ', ROLES)).toEqual([])
  })
})

describe('Composer 原子块（票 10）', () => {
  beforeEach(() => {
    useUiStore.setState({
      mode: 'pack',
      fastRole: null,
      team: [member('产品策划'), member('后端'), member('UX', 'sleeping')],
      pending: [],
      timeline: [],
    })
  })
  afterEach(() => vi.restoreAllMocks())

  it('点名一个角色后，退格一次删除整个点名，不留残字', async () => {
    const { el, root } = await render(<Composer />)
    await setComposer(el, '@产品')
    await clickLabel(el, '@产品策划')
    const ta = el.querySelector('textarea')!
    expect(ta.value).toBe('@产品策划 ')
    expect(el.querySelector('.atom-token')?.getAttribute('data-kind')).toBe('mention')
    expect(el.querySelector('.atom-token')?.getAttribute('data-value')).toBe('产品策划')
    await keyAt(ta, 'Backspace', ta.value.length)
    expect(ta.value).toBe('')
    expect(ta.value).not.toMatch(/产|策/)
    root.unmount()
  })

  it('手打路径与弹层路径是同一种 path 块；退格一次删整段', async () => {
    vi.useFakeTimers()
    vi.spyOn(api, 'repoPaths').mockResolvedValue(['src/', 'src/main.rs', 'src/lib.rs'])
    const { el, root } = await render(<Composer />)
    try {
    await setComposer(el, '看 #ui/App.tsx ')
    const typed = el.querySelector('.atom-token')
    expect(typed?.getAttribute('data-kind')).toBe('path')
    expect(typed?.getAttribute('data-value')).toBe('ui/App.tsx')
    expect(typed?.className).toBe('atom-token')

    await setComposer(el, '看 #ui/App.tsx #sr')
    await act(async () => { await vi.advanceTimersByTimeAsync(200) })
    await clickLabel(el, '#src/main.rs')
    const atoms = [...el.querySelectorAll('.atom-token')]
    expect(atoms.map((n) => n.getAttribute('data-kind'))).toEqual(['path', 'path'])
    expect(new Set(atoms.map((n) => n.className))).toEqual(new Set(['atom-token']))
    expect(atoms.map((n) => n.getAttribute('data-value'))).toEqual(['ui/App.tsx', 'src/main.rs'])

    const ta = el.querySelector('textarea')!
    await keyAt(ta, 'Backspace', ta.value.length)
    expect(ta.value).toBe('看 #ui/App.tsx ')
    expect(ta.value).not.toContain('main.rs')
    expect(el.querySelector('.atom-token')?.getAttribute('data-value')).toBe('ui/App.tsx')
    } finally {
      vi.useRealTimers()
      root.unmount()
    }
  })

  it('目录块不把子文件展进输入框，退格一次删掉这条路径', async () => {
    vi.useFakeTimers()
    vi.spyOn(api, 'repoPaths').mockResolvedValue(['src/', 'src/main.rs', 'src/lib.rs'])
    const { el, root } = await render(<Composer />)
    try {
    await setComposer(el, '#src')
    await act(async () => { await vi.advanceTimersByTimeAsync(200) })
    expect(popupRow(el, '#src/main.rs')).toBeTruthy() // 弹层可以列出子文件（票 07：按行 data-label 找）
    await clickLabel(el, '#src/')
    const ta = el.querySelector('textarea')!
    expect(ta.value).toBe('#src/ ')
    expect(ta.value).not.toContain('main.rs')
    expect(ta.value).not.toContain('lib.rs')
    const tokens = [...el.querySelectorAll('.atom-token')]
    expect(tokens).toHaveLength(1)
    expect(tokens[0].getAttribute('data-kind')).toBe('path')
    expect(tokens[0].getAttribute('data-value')).toBe('src/')
    await keyAt(ta, 'Delete', 0)
    expect(ta.value).toBe('')
    } finally {
      vi.useRealTimers()
      root.unmount()
    }
  })

  it('点名块发送后正文仍是 @角色，界面不派活', async () => {
    const sendSpy = vi.spyOn(api, 'sendMessage')
    const dispSpy = vi.spyOn(api, 'dispatch')
    const { el, root } = await render(<Composer />)
    await setComposer(el, '@产品')
    await clickLabel(el, '@产品策划')
    const ta = el.querySelector('textarea')!
    await act(async () => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    expect(sendSpy).toHaveBeenCalledWith('@产品策划 ', [])
    expect(dispSpy).not.toHaveBeenCalled()
    root.unmount()
  })
})

// 票 12：右栏文件或目录拖进输入框，与手打 / 弹层是同一种 path 原子块。
// 目录不展开；拖放是复制路径文本，不写磁盘。
const TREE: Record<string, RepoEntry[]> = {
  '': [
    { name: 'src', path: 'src', kind: 'dir' },
    { name: 'README.md', path: 'README.md', kind: 'file' },
    { name: 'alias', path: 'alias', kind: 'link' },
  ],
  src: [{ name: 'main.ts', path: 'src/main.ts', kind: 'file' }],
}

function treeitem(el: HTMLElement, name: string) {
  return [...el.querySelectorAll('[role=treeitem]')].find((n) => n.textContent?.includes(name)) as HTMLElement
}

function dragEvent(type: string, dt: DataTransfer) {
  // happy-dom 把 DragEvent 别名成 Event，构造选项里的 dataTransfer 会丢掉。
  // 与本文件粘贴测试一样挂到事件上，React 的 DragEventInterface 才能读到。
  const e = new Event(type, { bubbles: true, cancelable: true })
  Object.defineProperty(e, 'dataTransfer', { value: dt })
  return e
}

async function dragOnto(el: HTMLElement, name: string) {
  const src = treeitem(el, name)
  const onto = el.querySelector('[data-testid=composer]') as HTMLElement
  const dt = new DataTransfer()
  await act(async () => {
    src.dispatchEvent(dragEvent('dragstart', dt))
  })
  await act(async () => {
    onto.dispatchEvent(dragEvent('dragover', dt))
    onto.dispatchEvent(dragEvent('drop', dt))
  })
}

describe('从文件树拖进输入框（票 12）', () => {
  beforeEach(() => {
    useUiStore.setState({
      mode: 'pack',
      fastRole: null,
      team: [member('产品策划'), member('后端')],
      pending: [],
      timeline: [],
    })
    vi.spyOn(api, 'listRepoDir').mockImplementation(async (rel = '') => TREE[rel] ?? [])
    vi.spyOn(api, 'readRepoFile').mockResolvedValue('SHOULD-NOT-LEAK')
    vi.spyOn(api, 'writeRepoFile').mockResolvedValue(undefined)
    vi.spyOn(api, 'createRepoFile').mockResolvedValue(undefined)
    vi.spyOn(api, 'createRepoDir').mockResolvedValue(undefined)
  })
  afterEach(() => vi.restoreAllMocks())

  it('拖文件得到与手打相同的 path 块，退格一次删掉，发送时正文是 #路径', async () => {
    const sendSpy = vi.spyOn(api, 'sendMessage')
    const { el, root } = await render(
      <div>
        <FileTree />
        <Composer />
      </div>,
    )
    expect(treeitem(el, 'README.md').getAttribute('draggable')).toBe('true')
    await setComposer(el, '看 #ui/App.tsx ')
    const typed = el.querySelector('.atom-token')
    expect(typed?.getAttribute('data-kind')).toBe('path')
    expect(typed?.className).toBe('atom-token')

    await dragOnto(el, 'README.md')
    const ta = el.querySelector('textarea')!
    expect(ta.value).toBe('看 #ui/App.tsx #README.md ')
    expect(ta.value).not.toContain('SHOULD-NOT-LEAK')
    const atoms = [...el.querySelectorAll('.atom-token')]
    expect(atoms.map((n) => n.getAttribute('data-kind'))).toEqual(['path', 'path'])
    expect(atoms.map((n) => n.className)).toEqual(['atom-token', 'atom-token'])
    expect(atoms.map((n) => n.getAttribute('data-value'))).toEqual(['ui/App.tsx', 'README.md'])

    await keyAt(ta, 'Backspace', ta.value.length)
    expect(ta.value).toBe('看 #ui/App.tsx ')
    expect(ta.value).not.toContain('README')

    await dragOnto(el, 'README.md')
    await act(async () => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    expect(sendSpy).toHaveBeenCalledWith('看 #ui/App.tsx #README.md ', [])
    expect(api.writeRepoFile).not.toHaveBeenCalled()
    expect(api.createRepoFile).not.toHaveBeenCalled()
    expect(api.createRepoDir).not.toHaveBeenCalled()
    expect(api.readRepoFile).not.toHaveBeenCalled()
    expect(treeitem(el, 'README.md').textContent).toContain('README.md')
    root.unmount()
  })

  it('拖目录只插入一条带尾斜杠的路径，不展开子文件', async () => {
    const { el, root } = await render(
      <div>
        <FileTree />
        <Composer />
      </div>,
    )
    expect(treeitem(el, 'src').getAttribute('draggable')).toBe('true')
    await dragOnto(el, 'src')
    const ta = el.querySelector('textarea')!
    expect(ta.value).toBe('#src/ ')
    expect(ta.value).not.toContain('main.ts')
    const tokens = [...el.querySelectorAll('.atom-token')]
    expect(tokens).toHaveLength(1)
    expect(tokens[0].getAttribute('data-kind')).toBe('path')
    expect(tokens[0].getAttribute('data-value')).toBe('src/')
    await keyAt(ta, 'Backspace', ta.value.length)
    expect(ta.value).toBe('')
    expect(api.listRepoDir).not.toHaveBeenCalledWith('src')
    expect(api.readRepoFile).not.toHaveBeenCalled()
    expect(api.writeRepoFile).not.toHaveBeenCalled()
    root.unmount()
  })

  it('符号链接不能拖成路径块', async () => {
    const { el, root } = await render(
      <div>
        <FileTree />
        <Composer />
      </div>,
    )
    expect(treeitem(el, 'alias').getAttribute('draggable')).not.toBe('true')
    await dragOnto(el, 'alias')
    expect(el.querySelector('textarea')!.value).toBe('')
    expect(el.querySelector('.atom-token')).toBeNull()
    root.unmount()
  })
})

describe('Composer 图片放大（票 10）', () => {
  beforeEach(() => {
    useUiStore.setState({
      mode: 'fastpath', fastRole: '运维',
      team: [member('运维')], pending: [], timeline: [],
    })
  })
  afterEach(() => vi.restoreAllMocks())

  it('缩略图可放大，关闭预览回到输入框且不移除图片', async () => {
    vi.spyOn(api, 'stageAttachment').mockResolvedValue({
      media_type: 'image/png', path: '.hexagon/inbox/att-z.png', bytes: 11, name: 'shot.png',
    })
    const discardSpy = vi.spyOn(api, 'discardAttachments')
    const { el, root } = await render(<Composer />)
    await pasteEvent(el, [imgFile()])
    const thumb = el.querySelector('img')
    expect(thumb).toBeTruthy()
    await act(async () => { el.querySelector<HTMLButtonElement>('.attach-thumb')!.click() })
    // 票 07（components A17）：放大改用共享 Dialog，内容挂在 body 的 portal 里，按 document 查
    const zoom = document.querySelector('.attach-zoom')
    expect(zoom).toBeTruthy()
    expect(zoom?.querySelector('img')?.getAttribute('alt')).toBe('shot.png')
    await act(async () => { document.querySelector<HTMLButtonElement>('.attach-zoom-close')!.click() })
    expect(document.querySelector('.attach-zoom')).toBeNull()
    expect(el.querySelector('.attach-chip')).toBeTruthy()
    expect(discardSpy).not.toHaveBeenCalled()
    expect(document.activeElement).toBe(el.querySelector('textarea'))
    root.unmount()
  })

  it('Esc 关闭放大也回到输入框', async () => {
    vi.spyOn(api, 'stageAttachment').mockResolvedValue({
      media_type: 'image/png', path: '.hexagon/inbox/att-z2.png', bytes: 11, name: 'shot.png',
    })
    const { el, root } = await render(<Composer />)
    await pasteEvent(el, [imgFile()])
    await act(async () => { el.querySelector<HTMLButtonElement>('.attach-thumb')!.click() })
    expect(document.querySelector('.attach-zoom')).toBeTruthy() // 票 07：Dialog portal，按 document 查
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(document.querySelector('.attach-zoom')).toBeNull()
    expect(document.activeElement).toBe(el.querySelector('textarea'))
    root.unmount()
  })

  it('关闭钮只去掉这一张', async () => {
    vi.spyOn(api, 'stageAttachment').mockImplementation(async (name: string) => ({
      media_type: 'image/png', path: `.hexagon/inbox/${name}`, bytes: 11, name,
    }))
    const discardSpy = vi.spyOn(api, 'discardAttachments')
    const { el, root } = await render(<Composer />)
    await pasteEvent(el, [imgFile('a.png')])
    await pasteEvent(el, [imgFile('b.png')])
    expect(el.querySelectorAll('.attach-chip')).toHaveLength(2)
    await act(async () => { el.querySelectorAll<HTMLButtonElement>('.attach-remove')[0].click() })
    expect(el.querySelector('.attach-zoom')).toBeNull()
    expect(el.querySelectorAll('.attach-chip')).toHaveLength(1)
    expect(el.querySelector('.attach-thumb img')?.getAttribute('alt')).toBe('b.png')
    expect(discardSpy).toHaveBeenCalledTimes(1)
    expect(discardSpy).toHaveBeenCalledWith([
      expect.objectContaining({ path: '.hexagon/inbox/a.png', name: 'a.png' }),
    ])
    root.unmount()
  })
})

describe('发送成功才把时间线钉回真底', () => {
  beforeEach(() => {
    useUiStore.setState({
      mode: 'pack',
      fastRole: null,
      team: [member('产品策划')],
      pending: [],
      timeline: [],
      timelineStickReq: 0,
    })
  })
  afterEach(() => vi.restoreAllMocks())

  it('发送成功要求贴底', async () => {
    vi.spyOn(api, 'sendMessage').mockResolvedValue(1)
    vi.spyOn(useUiStore.getState(), 'invalidate').mockResolvedValue()
    const { el, root } = await render(<Composer />)
    await sendText(el, '把留白留在视口里')
    await act(async () => { await Promise.resolve() })
    expect(useUiStore.getState().timelineStickReq).toBe(1)
    root.unmount()
  })

  it('发送失败视口不动', async () => {
    vi.spyOn(api, 'sendMessage').mockRejectedValue(new Error('down'))
    const { el, root } = await render(<Composer />)
    await sendText(el, '这条发不出去')
    await act(async () => { await Promise.resolve() })
    expect(useUiStore.getState().timelineStickReq).toBe(0)
    root.unmount()
  })
})

describe('实例点名（可靠性 07）', () => {
  afterEach(() => vi.restoreAllMocks())
  it('同角色补全保留实例 ID，发送只走已有消息入口', async () => {
    useUiStore.setState({ team: [{ ...member('后端'), id: 'a0' }, { ...member('后端'), id: 'a1' }], pending: [], timeline: [] })
    const send = vi.spyOn(api, 'sendMessage').mockResolvedValue(1)
    const dispatch = vi.spyOn(api, 'dispatch').mockResolvedValue('finished')
    const { el, root } = await render(<Composer />)
    await setComposer(el, '@后端')
    // 票 07（D2）：同角色多实例行显示「后端 [a0]」，插入的 token 仍是 @后端[a0]
    expect(popupRow(el, '@后端[a0]')?.textContent).toContain('后端 [a0]')
    expect(popupRow(el, '@后端[a1]')).toBeTruthy()
    await clickLabel(el, '@后端[a1]')
    const ta = el.querySelector('textarea')!
    expect(ta.value).toBe('@后端[a1] ')
    expect(el.querySelector('.atom-token')?.getAttribute('data-value')).toBe('后端[a1]')
    await act(async () => { ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
    expect(send).toHaveBeenCalledWith('@后端[a1] ', [])
    expect(dispatch).not.toHaveBeenCalled()
    await act(async () => root.unmount())
  })
})

describe('负责人确认的发送三态', () => {
  afterEach(() => vi.restoreAllMocks())
  it('提交期间阻止重复发送，失败保留草稿并恢复可发送', async () => {
    useUiStore.setState({ mcpPending: false, team: [], timeline: [], pending: [] })
    let reject!: (reason: Error) => void
    const send = vi.spyOn(api, 'sendMessage').mockImplementation(() => new Promise((_, no) => { reject = no }))
    const { el, root } = await render(<Composer />)
    // 票 07（D1）：发送钮换成 32 圆 .composer-send（不再是旧 .btn.primary）
    const button = el.querySelector<HTMLButtonElement>('.composer-send')!
    expect(button.disabled).toBe(true)
    await sendText(el, '发送一次')
    expect(button.getAttribute('aria-busy')).toBe('true')
    await act(async () => { el.querySelector('textarea')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
    expect(send).toHaveBeenCalledTimes(1)
    await act(async () => { reject(new Error('offline')) })
    expect(el.querySelector('textarea')!.value).toBe('发送一次')
    expect(button.disabled).toBe(false)
    expect(button.getAttribute('aria-busy')).toBe('false')
    root.unmount()
  })
})

it('warns about the mentioned role before sending a computer task without changing model bindings', async () => {
  const i18n = (await import('./i18n')).default
  await i18n.changeLanguage('en')
  useUiStore.setState({ team: [member('QA')], mcpPending: false, projectRoot: '/project-a' })
  vi.spyOn(api, 'desktopStatus').mockResolvedValue({ project_root: '/project-a', enabled: true, active_project: null, active_agent: null, busy: false, paused: false, outcome_unknown: false, screenshot_count: 0, capture_preparation: 'preparing' })
  vi.spyOn(api, 'computerModels').mockResolvedValue({ project_root: '/project-a', roles: [{ agent_id: 'id-QA', vision: 'no_vision', model: 'text-model' }], vision_slots: ['vision'] })
  const send = vi.spyOn(api, 'sendMessage')
  const { el, root } = await render(<Composer />)
  try {
    const ta = el.querySelector('textarea')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(ta, '@QA inspect the screen')
      ta.dispatchEvent(new Event('input', { bubbles: true }))
    })
    expect(el.textContent).toContain('Preparing screenshots')
    expect(el.textContent).toContain('does not support screenshots')
    // 票 16B（control#readiness）：说明点名角色绑定的模型（目录无展示名时用 id）
    expect(el.textContent).toContain("QA's model text-model")
    expect(el.textContent).toContain('vision')
    expect(send).not.toHaveBeenCalled()
    expect(useUiStore.getState().team[0].model_slot).toBe('chat')
  } finally { await act(async () => root.unmount()); el.remove(); vi.restoreAllMocks() }
})

it('opens team settings for unknown screenshot capability while leaving text sending available', async () => {
  const i18n = (await import('./i18n')).default
  await i18n.changeLanguage('en')
  useUiStore.setState({ team: [member('QA')], mcpPending: false, projectRoot: '/project-a' })
  vi.spyOn(api, 'desktopStatus').mockResolvedValue({ project_root: '/project-a', enabled: true, active_project: null, active_agent: null, busy: false, paused: false, outcome_unknown: false, screenshot_count: 0, capture_preparation: 'ready' })
  vi.spyOn(api, 'computerModels').mockResolvedValue({ project_root: '/project-a', roles: [{ agent_id: 'id-QA', vision: 'unknown', model: 'custom-model' }], vision_slots: [] })
  const open = vi.fn()
  window.addEventListener('hexagon:computer-model-settings', open)
  const send = vi.spyOn(api, 'sendMessage').mockResolvedValue(1)
  const { el, root } = await render(<Composer />)
  try {
    expect(el.textContent).toContain('screenshot capability is unknown')
    expect(el.textContent).toContain('No configured vision slot is ready')
    await act(async () => [...el.querySelectorAll('button')].find(b => b.textContent === 'Check role models')!.click())
    expect(open).toHaveBeenCalledOnce()
    await sendText(el, '@QA write a plain text note')
    expect(send).toHaveBeenCalled()
    expect(useUiStore.getState().team[0].model_slot).toBe('chat')
  } finally { window.removeEventListener('hexagon:computer-model-settings', open); await act(async () => root.unmount()); el.remove(); vi.restoreAllMocks() }
})

it('discards a delayed model preflight after the workspace epoch changes', async () => {
  const i18n = (await import('./i18n')).default
  await i18n.changeLanguage('en')
  useUiStore.setState({ team: [member('QA')], mcpPending: false, projectRoot: '/project-a' })
  let finish!: (value: Awaited<ReturnType<typeof api.desktopStatus>>) => void
  const status = vi.spyOn(api, 'desktopStatus').mockImplementation(() => new Promise(resolve => { finish = resolve }))
  const models = vi.spyOn(api, 'computerModels').mockResolvedValue({ project_root: '/project-a', roles: [{ agent_id: 'id-QA', vision: 'no_vision', model: 'old-model' }], vision_slots: [] })
  const { el, root } = await render(<ComputerTaskReadiness mentions={[]} />)
  try {
    const old = finish
    await act(async () => useUiStore.getState().beginProjectSwitch())
    await act(async () => old({ project_root: '/project-a', enabled: true, active_project: null, active_agent: null, busy: false, paused: false, outcome_unknown: false, screenshot_count: 0, capture_preparation: 'preparing' }))
    expect(el.textContent).not.toContain('Preparing screenshots')
    expect(el.textContent).not.toContain('does not support screenshots')
    expect(models).not.toHaveBeenCalled()
    expect(status).toHaveBeenCalledOnce() // no query against a transitioning, unknown root
  } finally { await act(async () => root.unmount()); el.remove(); vi.restoreAllMocks() }
})

it('offers a direct computer settings entry when the model is ready but screenshots need preparation', async () => {
  const i18n = (await import('./i18n')).default
  await i18n.changeLanguage('en')
  useUiStore.setState({ team: [member('QA')], projectRoot: '/project-a' })
  vi.spyOn(api, 'desktopStatus').mockResolvedValue({ project_root: '/project-a', enabled: true, active_project: null, active_agent: null, busy: false, paused: true, outcome_unknown: false, screenshot_count: 0, capture_preparation: 'unprepared' })
  vi.spyOn(api, 'computerModels').mockResolvedValue({ project_root: '/project-a', roles: [{ agent_id: 'id-QA', vision: 'ready', model: 'vision-model' }], vision_slots: ['vision'] })
  const open = vi.fn()
  window.addEventListener('hexagon:computer-settings', open)
  const { el, root } = await render(<ComputerTaskReadiness mentions={[]} />)
  try {
    expect(el.textContent).toContain('Recheck screenshots')
    // 票 ui-redesign 14（D19 预检卡）：卡首是关闭 x，电脑操作入口改按标记取
    await act(async () => el.querySelector<HTMLButtonElement>('[data-readiness-computer]')!.click())
    expect(open).toHaveBeenCalledOnce()
    expect(el.textContent).not.toContain('does not support screenshots')
  } finally { window.removeEventListener('hexagon:computer-settings', open); await act(async () => root.unmount()); el.remove(); vi.restoreAllMocks() }
})

// 票 ui-redesign 14（control#readiness）：预检卡只提示不拦截——「仍然发送」走输入条自己的发送，关闭 x 收起同一组提示。
it('lets the readiness card send anyway or be dismissed without changing bindings', async () => {
  const i18n = (await import('./i18n')).default
  await i18n.changeLanguage('en')
  useUiStore.setState({ team: [member('QA')], projectRoot: '/project-a' })
  vi.spyOn(api, 'desktopStatus').mockResolvedValue({ project_root: '/project-a', enabled: true, active_project: null, active_agent: null, busy: false, paused: false, outcome_unknown: false, screenshot_count: 0, capture_preparation: 'ready' })
  vi.spyOn(api, 'computerModels').mockResolvedValue({ project_root: '/project-a', roles: [{ agent_id: 'id-QA', vision: 'no_vision', model: 'text-model' }], vision_slots: [] })
  const onSend = vi.fn()
  const { el, root } = await render(<ComputerTaskReadiness mentions={[]} onSend={onSend} />)
  try {
    expect(el.textContent).toContain('This task needs screenshots')
    await act(async () => el.querySelector<HTMLButtonElement>('[data-readiness-send]')!.click())
    expect(onSend).toHaveBeenCalledOnce()
    expect(el.querySelector('[data-readiness]')).toBeNull()
    expect(useUiStore.getState().team[0].model_slot).toBe('chat')
  } finally { await act(async () => root.unmount()); el.remove() }
  const again = await render(<ComputerTaskReadiness mentions={[]} />)
  try {
    expect(again.el.querySelector('[data-readiness-send]')).toBeNull() // 没有输入条发送就不出「仍然发送」
    await act(async () => again.el.querySelector<HTMLButtonElement>('[aria-label="Dismiss"]')!.click())
    expect(again.el.querySelector('[data-readiness]')).toBeNull()
  } finally { await act(async () => again.root.unmount()); again.el.remove(); vi.restoreAllMocks() }
})
