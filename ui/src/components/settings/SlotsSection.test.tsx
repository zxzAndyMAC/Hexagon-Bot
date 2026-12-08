import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { api, type ProvidersView } from '../../api'
import i18n from '../../i18n'
import { SlotsSection } from './SlotsSection'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const baseDoc = (): ProvidersView => ({
  providers: [],
  slots: {},
  search: { backend: 'deepseek', endpoint: null },
  search_key_set: false,
  search_key_required: true,
  search_key_set_by_backend: { deepseek: false, brave: false, custom: false },
})

let el: HTMLDivElement
let root: Root

beforeEach(async () => {
  await i18n.changeLanguage('en')
  el = document.createElement('div')
  document.body.append(el)
  root = createRoot(el)
  vi.spyOn(api, 'presetRoles').mockResolvedValue([])
  vi.spyOn(api, 'providerPresets').mockResolvedValue([])
})

afterEach(async () => {
  await act(async () => root.unmount())
  el.remove()
  document.body.innerHTML = ''
  vi.restoreAllMocks()
})

async function render() {
  await act(async () => root.render(<SlotsSection />))
  await act(async () => {})
}

describe('SlotsSection R02 search settings', () => {
  it('clears secret drafts when switching backends, so two slot keys cannot cross', async () => {
    let doc = baseDoc()
    const list = vi.spyOn(api, 'listProviders').mockImplementation(async () => doc)
    const save = vi.spyOn(api, 'saveSearchBackend').mockImplementation(async (backend, endpoint, secret) => {
      doc = { ...doc, search: { backend, endpoint: endpoint ?? null }, search_key_set: !!secret, search_key_required: backend !== 'custom' }
    })
    await render()

    const select = () => el.querySelector<HTMLSelectElement>('#search-backend-select')!
    const key = () => el.querySelector<HTMLInputElement>('#search-backend-key')!
    const choose = async (value: string) => {
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(select(), value)
        select().dispatchEvent(new Event('change', { bubbles: true }))
      })
    }
    const typeKey = async (value: string) => {
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(key(), value)
        key().dispatchEvent(new Event('input', { bubbles: true }))
      })
    }

    expect(select().value).toBe('deepseek')
    expect(el.textContent).toContain('Endpoint is fixed to https://api.deepseek.com/v1/tools/search.')
    await typeKey('deepseek-test-key')
    await choose('brave')
    expect(key().value).toBe('')
    await typeKey('brave-test-key')
    await act(async () => el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"] button')?.click())

    expect(save).toHaveBeenCalledWith('brave', undefined, 'brave-test-key')
    expect(save).not.toHaveBeenCalledWith('brave', undefined, 'deepseek-test-key')
    expect(list).toHaveBeenCalled()
  })

  it('keeps search save errors in the search section instead of the slot error outlet', async () => {
    vi.spyOn(api, 'listProviders').mockResolvedValue(baseDoc())
    vi.spyOn(api, 'saveSearchBackend').mockRejectedValue(new Error('search fixture rejected'))
    await render()
    const key = el.querySelector<HTMLInputElement>('#search-backend-key')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(key, 'fixture-key')
      key.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"] button')?.click())
    const section = el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"]')!
    expect(section.querySelector('[role="alert"]')?.textContent ?? '').toContain('search fixture rejected')
    expect(el.querySelector('[aria-label="Slots"] > [role="alert"]')).toBeNull()
  })

  it('removes the search slot, clears its draft, and returns focus to the backend selector', async () => {
    let doc = baseDoc()
    vi.spyOn(api, 'listProviders').mockImplementation(async () => doc)
    vi.spyOn(api, 'removeSearchBackend').mockImplementation(async () => {
      doc = { providers: [], slots: {}, search_key_set: false, search_key_required: true }
    })
    await render()
    const section = () => el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"]')!
    await act(async () => section().querySelectorAll('button')[1].click())
    expect(el.querySelector('#search-backend-key')).toBeNull()
    expect(el.querySelector<HTMLSelectElement>('#search-backend-select')!.value).toBe('')
    expect(document.activeElement).toBe(el.querySelector('#search-backend-select'))
    expect(el.querySelector('[role="status"]')?.textContent).toContain('Removed')
  })

  it('reuses only the selected backend retained key after removal', async () => {
    let doc: ProvidersView = {
      ...baseDoc(),
      search_key_set: true,
      search_key_set_by_backend: { deepseek: true, brave: true, custom: false },
    }
    const list = vi.spyOn(api, 'listProviders').mockImplementation(async () => doc)
    const remove = vi.spyOn(api, 'removeSearchBackend').mockImplementation(async () => {
      doc = { ...doc, search: undefined, search_key_set: false }
    })
    const save = vi.spyOn(api, 'saveSearchBackend').mockResolvedValue(undefined)
    await render()
    const section = () => el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"]')!
    await act(async () => section().querySelectorAll('button')[1].click())
    expect(remove).toHaveBeenCalledOnce()
    const select = el.querySelector<HTMLSelectElement>('#search-backend-select')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(select, 'brave')
      select.dispatchEvent(new Event('change', { bubbles: true }))
    })
    expect(el.querySelector<HTMLInputElement>('#search-backend-key')!.value).toBe('')
    expect(section().querySelector<HTMLButtonElement>('button')!.getAttribute('aria-disabled')).toBe('false')
    await act(async () => section().querySelector<HTMLButtonElement>('button')!.click())
    expect(save).toHaveBeenCalledWith('brave', undefined, undefined)
    expect(list).toHaveBeenCalled()
  })

  it('does not borrow a retained DeepSeek key for Brave after removal, but restores DeepSeek blank-save', async () => {
    let doc: ProvidersView = {
      ...baseDoc(),
      search_key_set: true,
      search_key_set_by_backend: { deepseek: true, brave: false, custom: false },
    }
    vi.spyOn(api, 'listProviders').mockImplementation(async () => doc)
    vi.spyOn(api, 'removeSearchBackend').mockImplementation(async () => {
      doc = { ...doc, search: undefined, search_key_set: false }
    })
    const save = vi.spyOn(api, 'saveSearchBackend').mockResolvedValue(undefined)
    await render()
    const section = () => el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"]')!
    await act(async () => section().querySelectorAll('button')[1].click())
    const select = el.querySelector<HTMLSelectElement>('#search-backend-select')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(select, 'brave')
      select.dispatchEvent(new Event('change', { bubbles: true }))
    })
    const saveButton = section().querySelector<HTMLButtonElement>('button')!
    expect(saveButton.getAttribute('aria-disabled')).toBe('true')
    expect(saveButton.getAttribute('title')).toContain('Key required')
    await act(async () => saveButton.click())
    expect(save).not.toHaveBeenCalled()
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(select, 'deepseek')
      select.dispatchEvent(new Event('change', { bubbles: true }))
    })
    expect(section().querySelector<HTMLButtonElement>('button')!.getAttribute('aria-disabled')).toBe('false')
    await act(async () => section().querySelector<HTMLButtonElement>('button')!.click())
    expect(save).toHaveBeenCalledWith('deepseek', undefined, undefined)
  })

  it('shows an unsaved state when a selected backend has a retained key', async () => {
    const doc: ProvidersView = {
      ...baseDoc(),
      search_key_set: true,
      search_key_set_by_backend: { deepseek: true, brave: true, custom: false },
    }
    vi.spyOn(api, 'listProviders').mockResolvedValue(doc)
    const save = vi.spyOn(api, 'saveSearchBackend').mockResolvedValue(undefined)
    await render()
    const select = el.querySelector<HTMLSelectElement>('#search-backend-select')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(select, 'brave')
      select.dispatchEvent(new Event('change', { bubbles: true }))
    })
    expect(el.querySelector('[role="status"]')?.textContent).toContain('Changes not saved')
    const saveButton = el.querySelector<HTMLButtonElement>('[aria-labelledby="search-backend-heading"] button')!
    expect(saveButton.getAttribute('aria-disabled')).toBe('false')
    await act(async () => saveButton.click())
    expect(save).toHaveBeenCalledWith('brave', undefined, undefined)
  })

  it('shows missing and saving states, and saves an anonymous custom endpoint without a key', async () => {
    let doc = baseDoc()
    vi.spyOn(api, 'listProviders').mockImplementation(async () => doc)
    let resolveSave!: () => void
    const save = vi.spyOn(api, 'saveSearchBackend').mockImplementation((backend, endpoint, secret) => new Promise<void>((resolve) => {
      expect(backend).toBe('custom')
      expect(endpoint).toBe('https://search.example.test/api')
      expect(secret).toBeUndefined()
      resolveSave = () => { doc = { ...doc, search: { backend, endpoint: endpoint ?? null }, search_key_set: false, search_key_required: false }; resolve() }
    }))
    await render()
    expect(el.querySelector('[role="status"]')?.textContent).toContain('Key required')

    const select = el.querySelector<HTMLSelectElement>('#search-backend-select')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(select, 'custom')
      select.dispatchEvent(new Event('change', { bubbles: true }))
    })
    const endpoint = el.querySelector<HTMLInputElement>('#search-backend-endpoint')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(endpoint, 'https://search.example.test/api')
      endpoint.dispatchEvent(new Event('input', { bubbles: true }))
    })
    expect(el.querySelector('[role="status"]')?.textContent).toContain('Changes not saved')
    act(() => { el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"] button')?.click() })
    expect(el.querySelector('[role="status"]')?.textContent).toContain('Saving')
    expect(el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"]')?.getAttribute('aria-busy')).toBe('true')
    expect(el.querySelector<HTMLInputElement>('#search-backend-key')?.disabled).toBe(true)
    await act(async () => resolveSave())
    expect(save).toHaveBeenCalledWith('custom', 'https://search.example.test/api', undefined)
    expect(el.querySelector('[role="status"]')?.textContent).toContain('Configured')
  })

  it('clears a stale draft when delayed providers refresh selects another backend', async () => {
    let resolveInitial!: (value: ProvidersView) => void
    const initial = new Promise<ProvidersView>((resolve) => { resolveInitial = resolve })
    const list = vi.spyOn(api, 'listProviders').mockReturnValueOnce(initial).mockResolvedValue(baseDoc())
    const save = vi.spyOn(api, 'saveSearchBackend').mockResolvedValue(undefined)
    await render()
    const select = () => el.querySelector<HTMLSelectElement>('#search-backend-select')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(select(), 'brave')
      select().dispatchEvent(new Event('change', { bubbles: true }))
    })
    const key = el.querySelector<HTMLInputElement>('#search-backend-key')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(key, 'brave-draft')
      key.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => { resolveInitial(baseDoc()) })
    expect(select().value).toBe('deepseek')
    expect(el.querySelector<HTMLInputElement>('#search-backend-key')?.value).toBe('')
    await act(async () => el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"] button')?.click())
    expect(save).not.toHaveBeenCalled()
    expect(list).toHaveBeenCalledOnce()
  })

  it('clears a custom key draft when a second refresh changes an undefined endpoint to marker B', async () => {
    let doc: ProvidersView = {
      ...baseDoc(),
      search: { backend: 'custom', endpoint: null },
      search_key_required: false,
    }
    const list = vi.spyOn(api, 'listProviders').mockImplementation(async () => doc)
    const save = vi.spyOn(api, 'saveSearchBackend').mockImplementation(async () => {
      doc = {
        ...doc,
        search: { backend: 'custom', endpoint: 'https://custom.example [stored:marker-b-path-query]' },
        search_key_required: false,
      }
    })
    await render()
    const endpoint = el.querySelector<HTMLInputElement>('#search-backend-endpoint')!
    const key = el.querySelector<HTMLInputElement>('#search-backend-key')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(endpoint, 'https://custom.example/path-a')
      endpoint.dispatchEvent(new Event('input', { bubbles: true }))
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(key, 'stale-custom-key')
      key.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"] button')?.click())
    expect(save).toHaveBeenCalledWith('custom', 'https://custom.example/path-a', 'stale-custom-key')
    expect(list).toHaveBeenCalledTimes(2)
    expect(el.querySelector<HTMLInputElement>('#search-backend-key')?.value).toBe('')
    expect(el.querySelector<HTMLInputElement>('#search-backend-endpoint')?.value).toBe('https://custom.example')
  })

  it('invalidates a custom key typed before the first list resolves to a new marker', async () => {
    let resolveInitial!: (value: ProvidersView) => void
    const initial = new Promise<ProvidersView>((resolve) => { resolveInitial = resolve })
    const retainedB = 'https://custom.example [stored:marker-b-path-query]'
    const list = vi.spyOn(api, 'listProviders').mockReturnValueOnce(initial).mockResolvedValue({
      ...baseDoc(),
      search: { backend: 'custom', endpoint: retainedB },
      search_key_required: false,
    })
    const save = vi.spyOn(api, 'saveSearchBackend').mockResolvedValue(undefined)
    await render()
    const select = () => el.querySelector<HTMLSelectElement>('#search-backend-select')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(select(), 'custom')
      select().dispatchEvent(new Event('change', { bubbles: true }))
    })
    const endpoint = () => el.querySelector<HTMLInputElement>('#search-backend-endpoint')!
    const key = () => el.querySelector<HTMLInputElement>('#search-backend-key')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(endpoint(), 'https://custom.example/path-a')
      endpoint().dispatchEvent(new Event('input', { bubbles: true }))
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(key(), 'stale-a-key')
      key().dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => resolveInitial({
      ...baseDoc(),
      search: { backend: 'custom', endpoint: retainedB },
      search_key_required: false,
    }))
    expect(select().value).toBe('custom')
    expect(endpoint().value).toBe('https://custom.example')
    expect(key().value).toBe('')
    await act(async () => el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"] button')?.click())
    expect(save).toHaveBeenCalledWith('custom', retainedB, undefined)
    expect(list).toHaveBeenCalledTimes(2)
  })

  it('invalidates a custom draft when a bound slot refresh changes the persisted destination', async () => {
    const markerB = 'https://custom.example/shared [stored:marker-b-path-query]'
    let doc: ProvidersView = {
      ...baseDoc(),
      providers: [{ id: 'provider-a', name: 'Provider A', kind: 'openai', base_url: 'https://provider-a.test', models: [{ id: 'model-a', name: 'Model A', group: null, caps: [], context_window: null, max_output: null }], enabled: true, key_set: true }],
      slots: { default: { provider_id: 'provider-a', model: 'model-a' } },
      search: { backend: 'custom', endpoint: 'https://custom.example/path-a?old=1' },
      search_key_required: false,
    }
    const list = vi.spyOn(api, 'listProviders').mockImplementation(async () => doc)
    const removeSlot = vi.spyOn(api, 'removeSlotBinding').mockImplementation(async () => {
      doc = { ...doc, slots: {}, search: { backend: 'custom', endpoint: markerB }, search_key_required: false }
    })
    const setSlot = vi.spyOn(api, 'setSlotBinding').mockImplementation(async () => {
      doc = { ...doc, slots: { default: { provider_id: 'provider-a', model: 'model-a' } } }
    })
    const saveSearch = vi.spyOn(api, 'saveSearchBackend').mockResolvedValue(undefined)
    await render()

    const section = () => el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"]')!
    const endpoint = () => el.querySelector<HTMLInputElement>('#search-backend-endpoint')!
    const key = () => el.querySelector<HTMLInputElement>('#search-backend-key')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(endpoint(), 'https://custom.example/path-a?old=1')
      endpoint().dispatchEvent(new Event('input', { bubbles: true }))
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(key(), 'stale-a-key')
      key().dispatchEvent(new Event('input', { bubbles: true }))
    })

    const row = () => el.querySelector<HTMLElement>('[data-slot-row="default"]')!
    await act(async () => row().querySelectorAll<HTMLButtonElement>('button')[1].click())
    expect(removeSlot).toHaveBeenCalledWith('default')
    expect(key().value).toBe('')
    expect(endpoint().value).toBe('https://custom.example/shared')
    expect(saveSearch).not.toHaveBeenCalled()

    const provider = row().querySelector<HTMLSelectElement>('select')!
    const model = row().querySelector<HTMLInputElement>('input')!
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(provider, 'provider-a')
      provider.dispatchEvent(new Event('change', { bubbles: true }))
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(model, 'model-a')
      model.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => row().querySelector<HTMLButtonElement>('button')!.click())
    expect(setSlot).toHaveBeenCalledWith('default', 'provider-a', 'model-a')
    expect(key().value).toBe('')

    await act(async () => section().querySelector<HTMLButtonElement>('button')!.click())
    expect(saveSearch).toHaveBeenCalledWith('custom', markerB, undefined)
    expect(saveSearch).not.toHaveBeenCalledWith('custom', expect.anything(), 'stale-a-key')
    expect(list.mock.calls.length).toBeGreaterThanOrEqual(3)
  })

  it('shows only the retained custom origin and preserves its hidden path on blank save', async () => {
    const masked = 'https://custom.example [stored:opaque-reference]'
    const doc: ProvidersView = {
      ...baseDoc(),
      search: { backend: 'custom', endpoint: masked },
      search_key_set: false,
      search_key_required: false,
      search_key_set_by_backend: { deepseek: false, brave: false, custom: false },
    }
    vi.spyOn(api, 'listProviders').mockResolvedValue(doc)
    const save = vi.spyOn(api, 'saveSearchBackend').mockResolvedValue(undefined)
    await render()
    expect(el.querySelector<HTMLInputElement>('#search-backend-endpoint')?.value).toBe('https://custom.example')
    expect(el.querySelector<HTMLInputElement>('#search-backend-endpoint')?.value).not.toContain('stored:')
    await act(async () => el.querySelector<HTMLElement>('[aria-labelledby="search-backend-heading"] button')?.click())
    expect(save).toHaveBeenCalledWith('custom', masked, undefined)
  })
})
