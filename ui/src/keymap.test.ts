import { beforeEach, describe, expect, it } from 'vitest'
import {
  ACTIONS,
  DEFAULTS,
  bindingFor,
  formatBinding,
  isComposingEvent,
  matches,
  resetBinding,
  setBinding,
  type ActionId,
} from './keymap'

beforeEach(() => {
  localStorage.clear()
})

describe('keymap.ts v2 unified registry (interaction.md §4)', () => {
  const REQUIRED_ACTIONS: [ActionId, string][] = [
    ['newChat', 'mod+N'],
    ['viewChat', 'mod+1'],
    ['viewBots', 'mod+2'],
    ['viewUsage', 'mod+3'],
    ['toggleSidebar', 'mod+B'],
    ['toggleBrowserSidecar', 'alt+mod+B'],
    ['toggleSidecarFullWidth', 'mod+\\'],
    ['focusMode', 'mod+.'],
    ['aiCreateBotOrGroup', 'mod+G'],
    ['toggleElementAnnotate', 'alt+mod+E'],
    ['toggleDevTools', 'alt+mod+I'],
    ['pauseCua', 'shift+mod+.'],
    ['commandPalette', 'mod+K'],
  ]

  it('registers all interaction.md actions with exact canonical defaults', () => {
    const ids = new Set(ACTIONS.map((a) => a.id))
    for (const [id, binding] of REQUIRED_ACTIONS) {
      expect(ids.has(id)).toBe(true)
      expect(DEFAULTS[id]).toBe(binding)
      expect(bindingFor(id)).toBe(binding)
    }
    expect(ids.has('focusToasts')).toBe(true)
  })

  it('formats bindings cleanly for macOS (⌘/⌥/⇧) and Windows/Linux (Ctrl/Alt/Shift)', () => {
    expect(formatBinding('mod+K', true)).toBe('⌘K')
    expect(formatBinding('mod+K', false)).toBe('Ctrl+K')
    expect(formatBinding('alt+mod+B', true)).toBe('⌥⌘B')
    expect(formatBinding('alt+mod+B', false)).toBe('Alt+Ctrl+B')
    expect(formatBinding('shift+mod+.', true)).toBe('⇧⌘.')
    expect(formatBinding('shift+mod+.', false)).toBe('Shift+Ctrl+.')
    expect(formatBinding('mod+\\', true)).toBe('⌘\\')
    expect(formatBinding('mod+\\', false)).toBe('Ctrl+\\')
  })

  it('matches shift+mod+. (including US Shift+> -> Period) and alt+mod+E/I/B', () => {
    const macPause = new KeyboardEvent('keydown', { key: '>', code: 'Period', metaKey: true, shiftKey: true })
    expect(matches(macPause, 'shift+mod+.', true)).toBe(true)
    expect(matches(macPause, 'shift+mod+.', false)).toBe(false)

    const winPause = new KeyboardEvent('keydown', { key: '.', code: 'Period', ctrlKey: true, shiftKey: true })
    expect(matches(winPause, 'shift+mod+.', false)).toBe(true)
    expect(matches(winPause, 'shift+mod+.', true)).toBe(false)

    const macAnnotate = new KeyboardEvent('keydown', { key: 'Dead', code: 'KeyE', metaKey: true, altKey: true })
    expect(matches(macAnnotate, 'alt+mod+E', true)).toBe(true)

    const macFullWidth = new KeyboardEvent('keydown', { key: '\\', code: 'Backslash', metaKey: true })
    expect(matches(macFullWidth, 'mod+\\', true)).toBe(true)
  })

  it('supports custom overrides, reset, and IME composing detection', () => {
    setBinding('commandPalette', 'mod+P')
    expect(bindingFor('commandPalette')).toBe('mod+P')
    resetBinding('commandPalette')
    expect(bindingFor('commandPalette')).toBe('mod+K')

    expect(isComposingEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true }))).toBe(true)
    expect(isComposingEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: false }))).toBe(false)
  })
})
