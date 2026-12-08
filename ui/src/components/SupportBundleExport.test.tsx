import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { beforeEach, afterEach, expect, it, vi } from 'vitest'
import { save } from '@tauri-apps/plugin-dialog'
import { api } from '../api'
import { useUiStore } from '../store'
import { resetBinding, setBinding } from '../keymap'
import i18n from '../i18n'
import { SupportBundleExport } from './SupportBundleExport'

vi.mock('@tauri-apps/plugin-dialog', () => ({save:vi.fn()}))
;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true
const project = {project_root:'/synthetic/a',generation:71}
const scope = {project_alias:'project-demo',generation:71,root_event:3,event_watermark:9,
  state_read_at:'2026-12-03 15:00:00',event_count:5,request_count:1,page_limit:100,event_page_limited:false,request_page_limited:false}
let el: HTMLDivElement
let root: ReturnType<typeof createRoot>
const button = (key:string) => [...document.querySelectorAll('button')].find(b => b.textContent === i18n.t('supportBundle.' + key))!
const click = (key:string) => act(async () => button(key).click())
beforeEach(async () => {
  await i18n.changeLanguage('fr')
  useUiStore.setState({projectRoot:project.project_root,projectGeneration:71,projectEpoch:3,modalScope:'runtime'})
  el=document.createElement('div')
  document.body.append(el)
  root=createRoot(el)
  vi.spyOn(api,'previewSupportBundle').mockResolvedValue({ticket:'synthetic',scope,gaps:['request_cost_unknown']})
  vi.spyOn(api,'saveSupportBundle').mockResolvedValue()
  vi.spyOn(api,'cancelSupportBundle').mockResolvedValue(true)
  await act(async () => root.render(<SupportBundleExport root={3} water={9}/>))
})
afterEach(async () => {
  await act(async () => root.unmount())
  el.remove()
  resetBinding('exportSupportBundle')
  vi.restoreAllMocks()
  vi.mocked(save).mockReset()
})
it('opens a scoped preview with the active binding and saves that exact ticket after a language change', async () => {
  setBinding('exportSupportBundle','alt+mod+j')
  await act(async () => {window.dispatchEvent(new KeyboardEvent('keydown',{key:'j',altKey:true,ctrlKey:true,metaKey:true,bubbles:true}))})
  if (!document.querySelector('[role="dialog"]')) {
    // matches() resolves the platform mod and rejects a surplus modifier.
    await act(async () => {for(const mod of ['ctrlKey','metaKey']) window.dispatchEvent(new KeyboardEvent('keydown',{key:'j',altKey:true,[mod]:true,bubbles:true}))})
  }
  expect(api.previewSupportBundle).toHaveBeenCalledWith(3,9,project)
  expect(document.querySelector('[role="dialog"]')?.textContent).toContain('Part inconnue du coût')
  expect(api.saveSupportBundle).not.toHaveBeenCalled()
  await act(async () => {await i18n.changeLanguage('en')})
  vi.mocked(save).mockResolvedValue('/tmp/demo.json')
  await click('save')
  expect(api.saveSupportBundle).toHaveBeenCalledWith('synthetic','/tmp/demo.json',project)
  expect(el.textContent).toContain(i18n.t('supportBundle.saved'))
})
it('cancels a dismissed file picker and closes an already expired preview', async () => {
  vi.mocked(save).mockResolvedValue(null)
  vi.mocked(api.cancelSupportBundle).mockResolvedValue(false)
  await click('open')
  await click('save')
  expect(api.cancelSupportBundle).toHaveBeenCalledWith('synthetic',project)
  expect(api.saveSupportBundle).not.toHaveBeenCalled()
  expect(document.querySelector('[role="dialog"]')).toBeNull()
  expect(el.textContent).toContain('Export annulé')
})
it('keeps a failed write retryable and shows its outcome',async () => {
  vi.mocked(save).mockResolvedValue('/missing/bundle.json')
  vi.mocked(api.saveSupportBundle).mockRejectedValueOnce(new Error('unwritable'))
  await click('open')
  await click('save')
  expect(document.querySelector('[role="alert"]')?.textContent).toContain('Échec')
  await click('save')
  expect(el.textContent).toContain('Dossier de diagnostic enregistré')
})
it('discards a late picker after the same path reopens and honors a publication that beat cancellation',async () => {
  let picked!:(v:string)=>void
  vi.mocked(save).mockImplementationOnce(()=>new Promise(resolve=>{picked=resolve}))
  await click('open')
  await click('save')
  await act(async () => {useUiStore.setState({projectGeneration:72,projectEpoch:4});root.render(null)})
  await act(async()=>picked('/tmp/old.json'))
  expect(api.saveSupportBundle).not.toHaveBeenCalled()
  await act(async()=>root.render(<SupportBundleExport root={3} water={9}/>))
  let published!:()=>void
  vi.mocked(save).mockResolvedValue('/tmp/demo.json')
  vi.mocked(api.saveSupportBundle).mockImplementation(()=>new Promise(resolve=>{published=resolve}))
  vi.mocked(api.cancelSupportBundle).mockResolvedValue(false)
  await click('open')
  await click('save')
  await click('cancel')
  await act(async()=>published())
  expect(el.textContent).toContain('Dossier de diagnostic enregistré')
})

it('lets a cancelled slow read relinquish the host slot before reopening the same project', async () => {
  let finishOld!: () => void
  let finishRevoke!: () => void
  let hostTicket = ''
  vi.mocked(api.previewSupportBundle)
    .mockImplementationOnce(() => new Promise(resolve => {finishOld = () => {
      hostTicket = 'old'
      resolve({ticket:'old',scope,gaps:[]})
    }}))
    .mockImplementationOnce(async () => {
      hostTicket = 'new'
      return {ticket:'new',scope,gaps:[]}
    })
  vi.mocked(api.cancelSupportBundle).mockImplementationOnce(ticket => new Promise(resolve => {
    finishRevoke = () => {
      if (hostTicket === ticket) hostTicket = ''
      resolve(true)
    }
  }))
  await click('open')
  await click('cancel')
  await act(async () => root.render(<SupportBundleExport key="another-detail" root={3} water={9}/>))
  await click('open')
  expect(api.previewSupportBundle).toHaveBeenCalledTimes(1)
  await act(async () => finishOld())
  expect(api.cancelSupportBundle).toHaveBeenCalledWith('old',project)
  expect(api.previewSupportBundle).toHaveBeenCalledTimes(1)
  await act(async () => finishRevoke())
  expect(api.previewSupportBundle).toHaveBeenCalledTimes(2)
  vi.mocked(save).mockResolvedValue('/tmp/new.json')
  vi.mocked(api.saveSupportBundle).mockImplementation(async ticket => {
    if (ticket !== hostTicket) throw Error('expired')
  })
  await click('save')
  expect(api.saveSupportBundle).toHaveBeenCalledWith('new','/tmp/new.json',project)
  expect(el.textContent).toContain('Dossier de diagnostic enregistré')
})
