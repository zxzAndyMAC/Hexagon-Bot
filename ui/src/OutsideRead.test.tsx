// ADR 0103（2026-10-26 负责人裁决）：项目外读取的设置开关（components E5）与时间线行（C4）。
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import i18n from './i18n'
import { api } from './api'
import type { TimelineItem } from './api'
import { EventRow } from './components/Timeline'
import { OutsideReadRow } from './components/settings/OutsideReadRow'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const sys = (payload: Record<string, unknown>): TimelineItem => ({
  event: { id: 7, project_id: 'p1', kind: 'system', agent_id: 'a0', stage_run_id: null, payload, created_at: '' },
  message: null,
})

async function render(node: React.ReactNode) {
  const el = document.createElement('div')
  document.body.appendChild(el)
  const root = createRoot(el)
  await act(async () => { root.render(node) })
  return { el, unmount: () => { root.unmount(); el.remove() } }
}

afterEach(() => vi.restoreAllMocks())

describe('读取项目外的文件 · 设置开关', () => {
  it('读宿主状态，切换后经宿主确认才翻转', async () => {
    await i18n.changeLanguage('zh-CN')
    vi.spyOn(api, 'outsideReadGet').mockResolvedValue(true)
    const set = vi.spyOn(api, 'outsideReadSet').mockResolvedValue(undefined)
    const { el, unmount } = await render(<OutsideReadRow />)
    expect(el.textContent).toContain('读取项目外的文件')
    const sw = el.querySelector<HTMLButtonElement>('[data-outside-read]')!
    expect(sw.getAttribute('aria-checked')).toBe('true')
    await act(async () => { sw.click(); await new Promise((r) => setTimeout(r, 0)) })
    expect(set).toHaveBeenCalledWith(false)
    // 加载态会换外层节点，重新取
    expect(el.querySelector('[data-outside-read]')!.getAttribute('aria-checked')).toBe('false')
    unmount()
  })
})

describe('项目外读取 · 时间线行', () => {
  it('outside_read 写工具与绝对路径', async () => {
    await i18n.changeLanguage('zh-CN')
    const { el, unmount } = await render(
      <EventRow item={sys({ kind: 'outside_read', tool: 'fs_read', path: '/Users/me/Documents/spec.pdf' })} />)
    expect(el.textContent).toContain('fs_read 读取了项目外的 /Users/me/Documents/spec.pdf')
    unmount()
  })

  it('attachments_degraded 按 reason 分文案', async () => {
    await i18n.changeLanguage('zh-CN')
    const a = await render(<EventRow item={sys({ kind: 'attachments_degraded', count: 3, reason: 'request_limit' })} />)
    expect(a.el.textContent).toContain('3 张图超过单次请求上限，已改为路径')
    a.unmount()
    const b = await render(<EventRow item={sys({ kind: 'attachments_degraded', count: 1, reason: 'no_vision' })} />)
    expect(b.el.textContent).toContain('vision')
    b.unmount()
  })
})
