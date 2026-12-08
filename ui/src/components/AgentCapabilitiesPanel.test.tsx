import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { api } from '../api'
import i18n from '../i18n'
import { useUiStore } from '../store'
import type { AgentCapabilities } from '../gen/AgentCapabilities'
import { AgentCapabilitiesPanel } from './AgentCapabilitiesPanel'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true
let el: HTMLDivElement
let root: ReturnType<typeof createRoot>
const render = (active = true) => act(async () => root.render(<AgentCapabilitiesPanel active={active} />))
const choose = (id: string) => act(async () => {
  const select = el.querySelector('select')!
  select.value = id
  select.dispatchEvent(new Event('change', { bubbles: true }))
})
beforeEach(async () => {
  await i18n.changeLanguage('en')
  const team = ['a0','a1'].map(id => ({ id, role: 'QA', model_slot: null, status: 'active' as const, avatar_hash: null, avatar_override: false, model: null, duty: null, superior: null }))
  useUiStore.setState({ team, projectRoot: '/fixture/A', projectGeneration: 1, capabilityAgent: 'a1', projectEpoch: 7 })
  el = document.body.appendChild(document.createElement('div'))
  root = createRoot(el)
})
afterEach(async () => { await act(async () => root.unmount()); el.remove(); vi.restoreAllMocks() })

it('explains a remote override, a healthy service without authority, and discoverable non-preferred skills', async () => {
  await render()
  expect(el.querySelector('select')?.value).toBe('a1')
  const archive = el.querySelector('[data-service="archive"]')!.textContent
  expect(archive).toContain(i18n.t('capability.shadowed'))
  expect(archive).toContain(i18n.t('mcp.remoteHint'))
  expect(archive).toContain(i18n.t('capability.notLoaded'))
  expect(el.querySelector('[data-service="docs"]')?.textContent).toContain(i18n.t('capability.noServiceGrant'))
  const skill = el.querySelector('[data-skill="review-notes"]')!.textContent
  expect(skill).toContain(i18n.t('capability.otherSkill'))
  expect(skill).toContain(i18n.t('capability.discoverable'))
  expect(el.textContent).toContain(i18n.t('capability.context'))
  expect(el.textContent).toContain(i18n.t('capability.manual'))
})

it('distinguishes an unreadable manifest, duplicate candidates, a missing command and a pending load', async () => {
  const facts=await api.agentCapabilities('a1')
  const spec=facts.saved_services[2]
  const live=facts.running_services[0]
  const rows={...facts,saved_services:[spec,{...spec,name:'empty',spawnable:false},{...spec,name:'pending'}, {...spec,name:'ambiguous'}, {...spec,name:'ambiguous',version:'second'}],
    running_services:[{...live,version:'old',running_version:null,status:'down',reason:'timeout'}, {...live,name:'ambiguous',version:'one',status:'unknown',running_version:null,reason:'duplicate'}, {...live,name:'ambiguous',version:'two',status:'unknown',running_version:null,reason:'duplicate'}]}
  const read=vi.spyOn(api,'agentCapabilities').mockResolvedValue(rows)
  await render()
  const row=(n:string)=>el.querySelector('[data-service="'+n+'"]')!.textContent
  // I10 lets the owner explicitly apply a saved service in the current project.
  expect(row('pending')).toContain(i18n.t('mcpApply.apply'))
  expect(row('empty')).toContain(i18n.t('capability.noCommand'))
  expect(row('docs')).toContain(i18n.t('capability.timeout'))
  expect(row('docs')).toContain(i18n.t('mcpApply.retry'))
  expect(row('docs')).not.toContain('old')
  // A candidate that never registered is not displayed as a running version.
  expect(row('ambiguous')).not.toContain('two')
  expect(row('ambiguous')).toContain(i18n.t('capability.duplicate'))
  expect(row('ambiguous')).not.toContain(i18n.t('capability.drift'))
  read.mockResolvedValue({...rows,unreadable_service_sources:['project']})
  await render(false)
  await render(true)
  expect(el.textContent).toContain(i18n.t('capability.readError'))
  expect(row('docs')).not.toContain(i18n.t('capability.drift'))
})

it('refreshes displayed grants when the existing role editor saves', async () => {
  const facts=await api.agentCapabilities('a1')
  vi.spyOn(api,'agentCapabilities').mockResolvedValueOnce(facts).mockResolvedValue({...facts,grants:[{kind:'mcp',name:'docs'}]})
  vi.spyOn(api,'updateAgent').mockResolvedValue()
  vi.spyOn(api,'setAgentGrants').mockResolvedValue()
  vi.spyOn(useUiStore.getState(),'invalidate').mockResolvedValue()
  await render()
  const click=(key:string)=>act(async () => [...el.querySelectorAll('button')].find(b=>b.textContent===i18n.t(key))!.click())
  await click('agent.editRole')
  await click('agent.saveRole')
  expect(api.setAgentGrants).toHaveBeenCalledTimes(2)
  expect(el.querySelector('[data-service="docs"]')?.textContent).toContain(i18n.t('capability.grant'))
})

it('drops a late response after selecting another instance or replacing the project', async () => {
  const baseline = await api.agentCapabilities('a1')
  let late!: (data: AgentCapabilities) => void
  const read = vi.spyOn(api,'agentCapabilities')
    .mockReturnValueOnce(new Promise(resolve => { late = resolve }))
    .mockResolvedValueOnce({ ...baseline, agent: 'a0' })
  await render()
  await choose('a0')
  await act(async () => late({ ...baseline, missing_preferences: ['OLD_INSTANCE'] }))
  expect(read.mock.calls.map(args => args[0])).toEqual(['a1', 'a0'])
  expect(el.textContent).not.toContain('OLD_INSTANCE')
  let replaced!: (data: AgentCapabilities) => void
  read.mockReturnValueOnce(new Promise(resolve => { replaced = resolve }))
  await choose('a1')
  await act(async () => useUiStore.getState().beginProjectSwitch())
  await act(async () => replaced(baseline))
  expect(el.querySelector('[data-service]')).toBeNull()
})

it('clears the old facts when the same instance id receives a new native generation', async () => {
  const first = await api.agentCapabilities('a1')
  let finish!: (facts: AgentCapabilities) => void
  vi.spyOn(api, 'agentCapabilities')
    .mockResolvedValueOnce({...first, missing_preferences:['OLD_PROJECT']})
    .mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
  await render()
  expect(el.textContent).toContain('OLD_PROJECT')
  await act(async () => useUiStore.setState({projectGeneration:2}))
  expect(el.textContent).not.toContain('OLD_PROJECT')
  await act(async () => finish({...first, missing_preferences:['NEW_PROJECT']}))
  expect(el.textContent).toContain('NEW_PROJECT')
})

it('keeps the previous observation on refresh failure and re-reads the same agent after settings', async () => {
  const baseline = await api.agentCapabilities('a1')
  const read = vi.spyOn(api,'agentCapabilities').mockResolvedValueOnce(baseline)
    .mockRejectedValueOnce(new Error('fixture unavailable')).mockResolvedValueOnce(baseline)
  await render()
  const open = vi.fn()
  window.addEventListener('hexagon:open-settings-section',open)
  try {
    const button = (name: string) => [...el.querySelectorAll('button')].find(b => b.textContent === name)!
    await act(async () => button(i18n.t('settings.nav_mcp')).click())
    expect((open.mock.calls[0][0] as CustomEvent).detail).toBe('mcp')
    await render(false)
    await render(true)
    expect(el.querySelector('[role="alert"]')?.textContent).toContain(i18n.t('runtime.stale'))
    expect(el.querySelector('[data-service="archive"]')).toBeTruthy()
    await act(async () => el.querySelector<HTMLButtonElement>('[role="alert"] button')!.click())
    expect(read.mock.calls).toEqual([['a1'],['a1'],['a1']])
    expect(el.querySelector('[role="alert"]')).toBeNull()
  } finally { window.removeEventListener('hexagon:open-settings-section',open) }
})

it('finishes a slow owner read after apply and displays only a confirmed running version', async () => {
  vi.useFakeTimers()
  try {
    const original = await api.agentCapabilities('a1')
    const saved = original.saved_services.filter(s => s.name === 'docs')
    const live = original.running_services[0]
    const pending = { ...original, saved_services: saved, running_services: [] }
    const starting = { ...pending, running_services: [{ ...live, status: 'starting', running_version: null }] }
    let finish!: (value: AgentCapabilities) => void
    const read = vi.spyOn(api, 'agentCapabilities')
      .mockResolvedValueOnce(pending).mockResolvedValueOnce(starting)
      .mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
    const apply = vi.spyOn(api, 'applyMcpService').mockResolvedValue('applying')
    await render()
    const button = () => el.querySelector<HTMLButtonElement>('[data-service="docs"] button')!
    await act(async () => button().click())
    expect(apply).toHaveBeenCalledWith('docs', saved[0].version, { project_root: '/fixture/A', generation: 1 })
    expect(button().getAttribute('aria-disabled')).toBe('true')
    await act(async () => button().click())
    expect(apply).toHaveBeenCalledTimes(1)
    await act(async () => vi.advanceTimersByTimeAsync(450))
    await act(async () => vi.advanceTimersByTimeAsync(1350))
    expect(read).toHaveBeenCalledTimes(3)
    await act(async () => finish({ ...pending, running_services: [live] }))
    expect(el.querySelector('[data-service="docs"]')!.textContent).toContain(i18n.t('capability.up'))
    expect(button()).toBeNull()
  } finally { vi.useRealTimers() }
})
