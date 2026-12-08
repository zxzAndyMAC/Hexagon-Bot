import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import { api } from '../../api'
import type { McpConfiguration } from '../../gen/McpConfiguration'
import { bindingFor, formatBinding, resetBinding, setBinding } from '../../keymap'
import i18n from '../../i18n'
import { useUiStore } from '../../store'
import { McpSection } from './McpSection'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

it('keeps delayed feedback with the selected service and completes a slow handshake read', async () => {
  await i18n.changeLanguage('fr')
  vi.useFakeTimers()
  const el = document.body.appendChild(document.createElement('div'))
  const root = createRoot(el)
  const names = ['A', 'B']
  const project = { project_root: '/test', generation: 3 }
  useUiStore.setState({ projectRoot: project.project_root, projectGeneration: project.generation })
  const saved = names.map(name => ({ name, version: name + '2', winner: true, transport: 'stdio', disabled: false, source: 'global', spawnable: true }))
  const running = names.map(name => ({ name, version: name + '1', running_version: name + '1', status: 'up', captured_at: '2026-01-01', reason: null, announced_tools: ['echo'] }))
  const config = { saved, running, unreadable: [] }
  vi.spyOn(api, 'mcpEntries').mockResolvedValue(names.map(name => ({
    name, command: 'node', args: [], env: {}, headers: {}, cwd: null, url: null, transport: 'stdio', origin: 'global', disabled: false,
  })))
  const read = vi.spyOn(api, 'mcpConfiguration').mockResolvedValue(config)
  let late!: (v: 'busy') => void
  const apply = vi.spyOn(api, 'applyMcpService').mockImplementationOnce(() => new Promise(resolve => { late = resolve })).mockResolvedValue('applying')
  const select = (name: string) => act(async () => el.querySelector<HTMLElement>('[data-key="global:' + name + '"]')!.click())
  const button = () => el.querySelector<HTMLButtonElement>('[data-mcp-live] button')!
  setBinding('applyMcpService', 'alt+mod+r')
  try {
    await act(async () => root.render(<McpSection projectless={false} />))
    await select('A')
    expect(button().title).toContain(formatBinding(bindingFor('applyMcpService')))
    await act(async () => button().click())
    await select('B')
    await act(async () => late('busy'))
    expect(el.textContent).not.toContain(i18n.t('mcpApply.busy'))
    const starting = { ...config, running: [running[0], { ...running[1], status: 'starting', running_version: null }] }
    let finish!: (v: McpConfiguration) => void
    read.mockResolvedValueOnce(starting).mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
    await act(async () => button().click())
    expect(apply.mock.calls).toEqual([['A','A2',project],['B','B2',project]])
    await act(async () => vi.advanceTimersByTimeAsync(1800))
    expect(read).toHaveBeenCalledTimes(3)
    await act(async () => finish({ ...config, running: [running[0], { ...running[1], version: 'B2', running_version: 'B2' }] }))
    expect(button()).toBeNull()
    expect(el.querySelector('[data-mcp-live]')!.textContent).toContain('B2')
    read.mockResolvedValueOnce({ ...config, running: [running[0], { ...running[1], status: 'down', running_version: null, reason: 'interrupted' }] })
    await act(async () => vi.advanceTimersByTimeAsync(2500))
    expect(button().textContent).toBe(i18n.t('mcpApply.retry'))
    expect(el.querySelector('[data-mcp-live]')!.textContent).not.toContain('B1')
    const duplicate = { ...saved[1], version: 'B3' }
    read.mockResolvedValueOnce({ ...config, saved: [...saved, duplicate] })
    const entries = await api.mcpEntries()
    vi.mocked(api.mcpEntries).mockResolvedValueOnce([...entries, entries[1]])
    await act(async () => vi.advanceTimersByTimeAsync(2500))
    expect(el.querySelectorAll('[data-key="global:B"]')).toHaveLength(1)
    expect(el.querySelector('[data-mcp-live]')!.textContent).toContain(i18n.t('capability.duplicate'))
    expect(el.querySelector('[data-mcp-live]')!.textContent).toContain('B3')
    expect(button()).toBeNull()
    const remote = { ...entries[1], transport: 'remote', url: 'https://example.invalid' }
    vi.mocked(api.mcpEntries).mockResolvedValueOnce([...entries, remote])
    read.mockResolvedValueOnce({ ...config, saved: [...saved, { ...duplicate, transport: 'remote' }] })
    await act(async () => vi.advanceTimersByTimeAsync(2500))
    expect(el.querySelector<HTMLInputElement>('[data-mcp-form] [aria-label="URL"]')?.value).toBe(remote.url)
    const projectEntry = { ...entries[1], origin: 'project' }
    vi.mocked(api.mcpEntries).mockResolvedValueOnce([projectEntry])
    read.mockResolvedValueOnce({ ...config, saved: [
      { ...saved[1], winner: false }, { ...duplicate, winner: false, transport: 'remote' },
      { ...saved[1], version: 'project-B', source: 'project' },
    ] })
    await act(async () => vi.advanceTimersByTimeAsync(2500))
    await act(async () => el.querySelector<HTMLElement>('[data-key="project:B"]')!.click())
    const facts = el.querySelector('[data-mcp-live]')!
    expect([...facts.querySelectorAll('code')].map(c => c.textContent)).toEqual(['B2','B3','project-B','B1'])
    expect(facts.textContent!.split(i18n.t('capability.shadowed'))).toHaveLength(3)
  } finally {
    await act(async () => root.unmount())
    resetBinding('applyMcpService')
    el.remove()
    vi.useRealTimers()
    vi.restoreAllMocks()
  }
})

it('shows both saved candidates and disables name-based editing without an open project', async () => {
  await i18n.changeLanguage('fr')
  const el = document.body.appendChild(document.createElement('div'))
  const root = createRoot(el)
  useUiStore.setState({ projectRoot: null, projectGeneration: null })
  const base = { name: 'A', transport: 'stdio', origin: 'global', args: [], env: {}, headers: {}, cwd: null, url: null, disabled: false }
  vi.spyOn(api, 'mcpEntries').mockResolvedValue([{ ...base, command: 'first' }, { ...base, command: 'second' }])
  const observe = vi.spyOn(api, 'mcpConfiguration')
  const save = vi.spyOn(api, 'saveMcpService')
  try {
    await act(async () => root.render(<McpSection projectless />))
    const rows = el.querySelectorAll<HTMLElement>('[data-key="global:A"]')
    expect(rows).toHaveLength(1)
    await act(async () => rows[0].click())
    expect(el.textContent).toContain(i18n.t('mcpApply.editDuplicates'))
    const forms = [...el.querySelectorAll<HTMLElement>('[data-mcp-form]')]
    expect(forms.map(f => f.querySelector<HTMLInputElement>('[aria-label="' + i18n.t('mcp.fCommand') + '"]')!.value)).toEqual(['first','second'])
    expect(forms.every(f => f.querySelector('fieldset')?.disabled)).toBe(true)
    for (const label of ['mcp.save', 'mcp.del']) {
      expect(forms.flatMap(f => [...f.querySelectorAll('button')]).some(b => b.textContent === i18n.t(label))).toBe(false)
    }
    expect(observe).not.toHaveBeenCalled()
    expect(save).not.toHaveBeenCalled()
  } finally {
    await act(async () => root.unmount())
    el.remove()
    vi.restoreAllMocks()
  }
})
