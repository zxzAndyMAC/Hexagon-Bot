// Targeted regression tests for W2-UI-MARKDOWN-COMPOSER (Option A):
// - Feature 1: Safe user-bubble Markdown rendering + preserved single line breaks + XSS sanitization
// - Feature 2: Restrained Write/Preview toggle preserving exact draft, paste capsules & cursor selection
// - Feature 3: Markdown keyboard shortcuts (mod+B / mod+I / mod+E / fence auto-complete) with zero global conflicts
// - Feature 4: Long-paste auto-collapse capsule (>= 15 lines OR >= 1500 chars) + short-paste passthrough & session isolation
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { App } from '@/App'
import { MarkdownBody } from '@/components/MarkdownBody'
import { ToastHost } from '@/components/ToastHost'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport } from '@/transport/demoTransport'
import { useAppStore } from '@/store'
import {
  composeOutgoingMessage,
  expandSnippetIntoDraft,
  isLikelyCodeSnippet,
  LONG_PASTE_MIN_CHARS,
  LONG_PASTE_MIN_LINES,
  shouldCollapsePaste,
  toggleCodeFormatting,
  toggleWrapSelection,
  tryAutoCompleteCodeFenceOnEnter,
} from './markdownComposer'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null

async function mountApp(macOverride = false) {
  await i18n.changeLanguage('en')
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()

  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(
      <TooltipProvider delayDuration={0}>
        <App autoBootstrap={false} macOverride={macOverride} />
        <ToastHost />
      </TooltipProvider>,
    )
  })
  return host
}

function setTextareaValue(textarea: HTMLTextAreaElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
  setter?.call(textarea, value)
  textarea.dispatchEvent(new Event('input', { bubbles: true }))
}

function dispatchPaste(target: HTMLElement, text: string): Event {
  const event = new Event('paste', { bubbles: true, cancelable: true })
  Object.defineProperty(event, 'clipboardData', {
    value: {
      getData: (type: string) => (type === 'text/plain' ? text : ''),
    },
  })
  target.dispatchEvent(event)
  return event
}

async function flush() {
  await act(async () => {
    await new Promise((r) => setTimeout(r, 25))
  })
}

beforeEach(() => {
  localStorage.clear()
})

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  if (host) {
    host.remove()
    host = null
  }
  document.body.innerHTML = ''
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    sidebarCollapsed: false,
    commandPaletteOpen: false,
    settingsOpen: false,
    activeView: 'chat',
    toasts: [],
  })
})

describe('markdownComposer pure helpers', () => {
  it('toggles bold and italic cleanly without misfiring when italic is toggled inside bold', () => {
    // Wrap and unwrap bold
    const bolded = toggleWrapSelection('hello world', 6, 11, '**')
    expect(bolded).toEqual({ value: 'hello **world**', selectionStart: 8, selectionEnd: 13 })
    const unbolded = toggleWrapSelection(bolded.value, bolded.selectionStart, bolded.selectionEnd, '**')
    expect(unbolded).toEqual({ value: 'hello world', selectionStart: 6, selectionEnd: 11 })

    // Italic inside bold: **world** -> ***world*** -> **world**
    const boldItalic = toggleWrapSelection(bolded.value, bolded.selectionStart, bolded.selectionEnd, '*')
    expect(boldItalic).toEqual({ value: 'hello ***world***', selectionStart: 9, selectionEnd: 14 })
    const backToBold = toggleWrapSelection(boldItalic.value, boldItalic.selectionStart, boldItalic.selectionEnd, '*')
    expect(backToBold).toEqual({ value: 'hello **world**', selectionStart: 8, selectionEnd: 13 })

    // Bold inside italic: *world* -> ***world*** -> *world*
    const italic = toggleWrapSelection('hello world', 6, 11, '*')
    expect(italic).toEqual({ value: 'hello *world*', selectionStart: 7, selectionEnd: 12 })
    const italicBold = toggleWrapSelection(italic.value, italic.selectionStart, italic.selectionEnd, '**')
    expect(italicBold).toEqual({ value: 'hello ***world***', selectionStart: 9, selectionEnd: 14 })
    const backToItalic = toggleWrapSelection(italicBold.value, italicBold.selectionStart, italicBold.selectionEnd, '**')
    expect(backToItalic).toEqual({ value: 'hello *world*', selectionStart: 7, selectionEnd: 12 })

    // Collapsed cursor inserts pair with caret centered and unwraps on repeat
    const collapsedBold = toggleWrapSelection('abc', 3, 3, '**')
    expect(collapsedBold).toEqual({ value: 'abc****', selectionStart: 5, selectionEnd: 5 })
    const collapsedUnwrap = toggleWrapSelection(
      collapsedBold.value,
      collapsedBold.selectionStart,
      collapsedBold.selectionEnd,
      '**',
    )
    expect(collapsedUnwrap).toEqual({ value: 'abc', selectionStart: 3, selectionEnd: 3 })
  })

  it('toggles single-line inline code and multi-line fenced code blocks', () => {
    const inlineOn = toggleCodeFormatting('run cargo test', 4, 14)
    expect(inlineOn).toEqual({ value: 'run `cargo test`', selectionStart: 5, selectionEnd: 15 })
    const inlineOff = toggleCodeFormatting(inlineOn.value, inlineOn.selectionStart, inlineOn.selectionEnd)
    expect(inlineOff).toEqual({ value: 'run cargo test', selectionStart: 4, selectionEnd: 14 })

    const multi = 'let a = 1;\nlet b = 2;'
    const fencedOn = toggleCodeFormatting(multi, 0, multi.length)
    expect(fencedOn.value).toBe('```\nlet a = 1;\nlet b = 2;\n```')
    expect(fencedOn.selectionStart).toBe(4)
    expect(fencedOn.selectionEnd).toBe(4 + multi.length)
    const fencedOff = toggleCodeFormatting(fencedOn.value, fencedOn.selectionStart, fencedOn.selectionEnd)
    expect(fencedOff).toEqual({ value: multi, selectionStart: 0, selectionEnd: multi.length })
  })

  it('auto-completes opening code fences on Enter only when prior fence count is even and unclosed', () => {
    expect(tryAutoCompleteCodeFenceOnEnter('```rust', 7, 7)).toEqual({
      value: '```rust\n\n```',
      selectionStart: 8,
      selectionEnd: 8,
    })

    expect(tryAutoCompleteCodeFenceOnEnter('Intro\n```', 9, 9)).toEqual({
      value: 'Intro\n```\n\n```',
      selectionStart: 10,
      selectionEnd: 10,
    })

    // Odd prior fence count => closing an open block, MUST NOT auto-complete
    const closingDoc = '```rust\nfn main() {}\n```'
    expect(tryAutoCompleteCodeFenceOnEnter(closingDoc, closingDoc.length, closingDoc.length)).toBeNull()

    // Immediately following line already closes it => MUST NOT duplicate
    expect(tryAutoCompleteCodeFenceOnEnter('```rust\n```', 7, 7)).toBeNull()

    // Non-collapsed selection => MUST NOT auto-complete
    expect(tryAutoCompleteCodeFenceOnEnter('```rust', 0, 7)).toBeNull()
  })

  it('enforces exact long-paste collapse thresholds and lossless message composition', () => {
    expect(LONG_PASTE_MIN_LINES).toBe(15)
    expect(LONG_PASTE_MIN_CHARS).toBe(1500)

    const fourteenLines = Array.from({ length: 14 }, (_, i) => `line ${i + 1}`).join('\n')
    const fifteenLines = Array.from({ length: 15 }, (_, i) => `line ${i + 1}`).join('\n')
    expect(shouldCollapsePaste(fourteenLines)).toBe(false)
    expect(shouldCollapsePaste(fifteenLines)).toBe(true)
    expect(shouldCollapsePaste('a'.repeat(1499))).toBe(false)
    expect(shouldCollapsePaste('a'.repeat(1500))).toBe(true)
    expect(shouldCollapsePaste(Array.from({ length: 15 }, (_, i) => `line ${i}`).join('\r\n'))).toBe(true)

    const rustSnippet = [
      'pub fn compute(x: usize) -> usize {',
      '    let sum = x + 1;',
      '    return sum;',
      '}',
    ].join('\n')
    expect(isLikelyCodeSnippet(rustSnippet)).toBe(true)
    expect(isLikelyCodeSnippet('Hello team,\nPlease review the updated plan before Friday.\nThanks.')).toBe(false)

    expect(
      composeOutgoingMessage('Please review:\nLine 2', [{ text: '  indented\nline 2' }]),
    ).toBe('Please review:\nLine 2\n\n  indented\nline 2')

    expect(expandSnippetIntoDraft('Header:', 'body line 1\nbody line 2', 7, 7).value).toBe(
      'Header:\nbody line 1\nbody line 2',
    )
  })
})

describe('Feature 1: Safe user-bubble Markdown rendering + preserved single line breaks', () => {
  it('renders Markdown formatting, Shiki syntax highlighting + copy button, preserves <br>, and blocks XSS', async () => {
    const container = document.createElement('div')
    document.body.appendChild(container)
    const localRoot = createRoot(container)
    const md = [
      'Line 1',
      'Line 2 with **bold**, *italic*, and `inline_fn()`',
      '',
      '- item one',
      '  continued line',
      '',
      '> quote one',
      '> quote two',
      '',
      '```rust',
      'fn main() {',
      '    println!("hi");',
      '}',
      '```',
      '',
      '[safe](https://example.com) and [evil](javascript:alert(1))',
      '<script>window.__xss = 1</script><img src="x" onerror="window.__xss=2" />',
    ].join('\n')

    await act(async () => {
      localRoot.render(
        <div className="hx-md-user">
          <MarkdownBody preserveLineBreaks>{md}</MarkdownBody>
        </div>,
      )
    })

    // Single line breaks preserved as <br>
    expect(container.querySelectorAll('p br').length).toBeGreaterThanOrEqual(1)
    expect(container.querySelectorAll('blockquote br').length).toBeGreaterThanOrEqual(1)
    expect(container.querySelectorAll('li br').length).toBeGreaterThanOrEqual(1)
    // Formatting elements present
    expect(container.querySelector('strong')?.textContent).toBe('bold')
    expect(container.querySelector('em')?.textContent).toBe('italic')
    expect(container.querySelector('code')?.textContent).toBe('inline_fn()')
    // Zero-WASM Shiki highlighting + Copy button in fenced Rust block
    expect(container.querySelector('[data-slot="code-block"][data-code-lang="rust"]')).not.toBeNull()
    expect(container.querySelector('.hx-tk-k')).not.toBeNull()
    expect(container.querySelector('[data-code-copy]')).not.toBeNull()
    // Safe external link attributes, javascript: link neutralized
    const safeLink = container.querySelector('a[href="https://example.com"]')
    expect(safeLink?.getAttribute('target')).toBe('_blank')
    expect(safeLink?.getAttribute('rel')).toBe('noopener noreferrer')
    expect(container.querySelector('a[href^="javascript:"]')).toBeNull()
    // Zero raw HTML / XSS execution
    expect(container.querySelector('script')).toBeNull()
    expect(container.querySelector('img[onerror]')).toBeNull()

    // Ensure remarkSoftBreaks does NOT inject <br> inside code blocks, inline code, tables, or headings
    const structuredMd = [
      '# Heading',
      '',
      '| col1 | col2 |',
      '| --- | --- |',
      '| a | b |',
      '',
      '```ts',
      'const a = 1',
      'const b = 2',
      '```',
    ].join('\n')
    await act(async () => {
      localRoot.render(<MarkdownBody preserveLineBreaks>{structuredMd}</MarkdownBody>)
    })
    expect(container.querySelector('h1 br')).toBeNull()
    expect(container.querySelector('table br')).toBeNull()
    expect(container.querySelector('[data-slot="code-block"] br')).toBeNull()

    await act(async () => localRoot.unmount())
    container.remove()
  })

  it('renders sent user messages in ChatView via MarkdownBody with preserved single line breaks and Shiki code block', async () => {
    const el = await mountApp(false)
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    const message = 'First line\nSecond line **strong**\n\n```rust\nfn add(a: i32) -> i32 { a + 1 }\n```'

    await act(async () => {
      setTextareaValue(textarea, message)
    })
    const sendBtn = el.querySelector<HTMLButtonElement>('[data-send-btn]')!
    await act(async () => {
      sendBtn.click()
    })
    await flush()

    const userBubble = el.querySelector('[data-entry-kind="user_message"] .hx-md-user')
    expect(userBubble).not.toBeNull()
    expect(userBubble?.querySelector('br')).not.toBeNull()
    expect(userBubble?.querySelector('strong')?.textContent).toBe('strong')
    expect(userBubble?.querySelector('[data-slot="code-block"][data-code-lang="rust"]')).not.toBeNull()
    expect(userBubble?.querySelector('.hx-tk-k')).not.toBeNull()
    expect(userBubble?.querySelector('[data-code-copy]')).not.toBeNull()
  })
})

describe('Feature 2: Restrained Write / Preview toggle', () => {
  it('shows empty hint when empty, renders Markdown + pasted capsules in Preview, and restores draft & selection on Write', async () => {
    const el = await mountApp(false)
    const toggle = () => el.querySelector<HTMLButtonElement>('[data-composer-mode-toggle]')!

    // Empty preview state
    expect(toggle().getAttribute('aria-pressed')).toBe('false')
    await act(async () => {
      toggle().click()
    })
    expect(toggle().getAttribute('aria-pressed')).toBe('true')
    expect(el.querySelector('[data-composer-input]')).toBeNull()
    expect(el.querySelector('[data-slot="composer-preview-empty"]')).not.toBeNull()

    // Switch back to Write, type Markdown, set explicit selection, and paste a 16-line block
    await act(async () => {
      toggle().click()
    })
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    const draftText = 'Line A\n**Bold item**'
    await act(async () => {
      setTextareaValue(textarea, draftText)
    })
    await act(async () => {
      textarea.focus()
      textarea.setSelectionRange(7, 19)
      textarea.dispatchEvent(new Event('select', { bubbles: true }))
    })
    const longPaste = Array.from({ length: 16 }, (_, i) => `const v${i} = ${i};`).join('\n')
    await act(async () => {
      dispatchPaste(textarea, longPaste)
    })
    expect(el.querySelectorAll('[data-paste-capsule]').length).toBe(1)

    // Toggle to Preview: renders draft Markdown + pasted snippet losslessly
    await act(async () => {
      toggle().click()
    })
    const preview = el.querySelector('[data-slot="composer-preview"]')
    expect(preview).not.toBeNull()
    expect(preview?.querySelector('strong')?.textContent).toBe('Bold item')
    expect(preview?.querySelector('br')).not.toBeNull()
    expect(preview?.textContent).toContain('const v15 = 15;')

    // Toggle back to Write: exact draft, paste capsule, and selection range restored
    await act(async () => {
      toggle().click()
    })
    const restoredTextarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    expect(restoredTextarea.value).toBe(draftText)
    expect(restoredTextarea.selectionStart).toBe(7)
    expect(restoredTextarea.selectionEnd).toBe(19)
    expect(el.querySelectorAll('[data-paste-capsule]').length).toBe(1)

    // Switching activeSessionId resets composerMode from preview back to write
    await act(async () => {
      toggle().click()
    })
    expect(toggle().getAttribute('aria-pressed')).toBe('true')
    await act(async () => {
      await useAppStore.getState().createNewSession()
    })
    expect(toggle().getAttribute('aria-pressed')).toBe('false')
    expect(el.querySelector('[data-composer-input]')).not.toBeNull()
  })
})

describe('Feature 3: Markdown keyboard shortcuts with zero global conflicts', () => {
  it.each([
    { label: 'macOS (metaKey)', macOverride: true, modProps: { metaKey: true, ctrlKey: false } },
    { label: 'Windows/Linux (ctrlKey)', macOverride: false, modProps: { metaKey: false, ctrlKey: true } },
  ])('$label: mod+B/I/E work inside composer without toggling sidebar, while mod+B outside toggles sidebar', async ({ macOverride, modProps }) => {
    const el = await mountApp(macOverride)
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    await act(async () => {
      textarea.focus()
      setTextareaValue(textarea, 'hello world')
    })
    await act(async () => {
      textarea.setSelectionRange(6, 11)
    })

    // mod+B inside focused composer => bold wrap, sidebar remains open!
    expect(useAppStore.getState().sidebarCollapsed).toBe(false)
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'b', ...modProps, bubbles: true, cancelable: true }))
    })
    expect(textarea.value).toBe('hello **world**')
    expect(textarea.selectionStart).toBe(8)
    expect(textarea.selectionEnd).toBe(13)
    expect(useAppStore.getState().sidebarCollapsed).toBe(false)

    // mod+B again => unwraps bold
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'b', ...modProps, bubbles: true, cancelable: true }))
    })
    expect(textarea.value).toBe('hello world')
    expect(useAppStore.getState().sidebarCollapsed).toBe(false)

    // mod+I => wraps italic
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'i', ...modProps, bubbles: true, cancelable: true }))
    })
    expect(textarea.value).toBe('hello *world*')

    // mod+I again => unwraps italic
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'i', ...modProps, bubbles: true, cancelable: true }))
    })
    expect(textarea.value).toBe('hello world')

    // mod+E single-line => inline code
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'e', ...modProps, bubbles: true, cancelable: true }))
    })
    expect(textarea.value).toBe('hello `world`')

    // mod+E multi-line => fenced code block
    const multi = 'line 1\nline 2'
    await act(async () => {
      setTextareaValue(textarea, multi)
    })
    await act(async () => {
      textarea.setSelectionRange(0, multi.length)
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'e', ...modProps, bubbles: true, cancelable: true }))
    })
    expect(textarea.value).toBe('```\nline 1\nline 2\n```')

    // mod+B outside composer MUST still toggle sidebarCollapsed
    await act(async () => {
      textarea.blur()
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'b', ...modProps, bubbles: true, cancelable: true }))
    })
    expect(useAppStore.getState().sidebarCollapsed).toBe(true)
  })

  it('auto-completes ```rust on Enter, preserves Shift+Enter newline, plain Enter send, and @ popover navigation', async () => {
    const el = await mountApp(false)
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!

    // Typing ```rust + Enter completes closing fence without sending
    await act(async () => {
      textarea.focus()
      setTextareaValue(textarea, '```rust')
    })
    await act(async () => {
      textarea.setSelectionRange(7, 7)
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    expect(textarea.value).toBe('```rust\n\n```')
    expect(textarea.selectionStart).toBe(8)
    expect(textarea.selectionEnd).toBe(8)
    expect(el.querySelectorAll('[data-entry-kind="user_message"]').length).toBe(0)

    // Shift+Enter on plain text is NOT prevented (native newline preserved)
    await act(async () => {
      setTextareaValue(textarea, 'hello')
    })
    let shiftEnterEv!: KeyboardEvent
    await act(async () => {
      textarea.setSelectionRange(5, 5)
      shiftEnterEv = new KeyboardEvent('keydown', {
        key: 'Enter',
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      })
      textarea.dispatchEvent(shiftEnterEv)
    })
    expect(shiftEnterEv.defaultPrevented).toBe(false)

    // @ popover keyboard navigation remains intact
    await act(async () => {
      setTextareaValue(textarea, '@')
    })
    expect(el.querySelector('[data-slot="mention-popover"]')).not.toBeNull()
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    expect(el.querySelector('[data-slot="mention-popover"]')).toBeNull()
    expect(textarea.value).toMatch(/^@\S+ $/)
    expect(el.querySelectorAll('[data-entry-kind="user_message"]').length).toBe(0)

    // Plain Enter still sends
    await act(async () => {
      setTextareaValue(textarea, 'Send via Enter')
    })
    await act(async () => {
      textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    await flush()
    expect(el.querySelectorAll('[data-entry-kind="user_message"]').length).toBe(1)
  })
})

describe('Feature 4: Long-paste auto-collapse capsule & short-paste passthrough', () => {
  it('passes through short 5-line Rust paste natively without collapsing, and collapses >= 15 lines or >= 1500 chars with preview/expand/delete/send & session isolation', async () => {
    const el = await mountApp(false)
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!

    // Short 5-line Rust block MUST NOT collapse (defaultPrevented === false)
    const shortRust = [
      'fn main() {',
      '    let nums = vec![1, 2, 3];',
      '    let sum: i32 = nums.iter().sum();',
      '    println!("{sum}");',
      '}',
    ].join('\n')
    let shortPasteEv!: Event
    await act(async () => {
      shortPasteEv = dispatchPaste(textarea, shortRust)
    })
    expect(shortPasteEv.defaultPrevented).toBe(false)
    expect(el.querySelectorAll('[data-paste-capsule]').length).toBe(0)

    // >= 15 lines paste auto-collapses into a capsule
    const longCode = Array.from({ length: 16 }, (_, i) => `pub fn step_${i}() -> usize { ${i} }`).join('\n')
    let longPasteEv!: Event
    await act(async () => {
      longPasteEv = dispatchPaste(textarea, longCode)
    })
    expect(longPasteEv.defaultPrevented).toBe(true)
    const capsule = el.querySelector<HTMLElement>('[data-paste-capsule]')
    expect(capsule).not.toBeNull()
    const snippetId = capsule!.getAttribute('data-paste-capsule')!

    // Inline preview toggle inside capsule
    const previewBtn = el.querySelector<HTMLButtonElement>(`[data-paste-preview="${snippetId}"]`)!
    await act(async () => {
      previewBtn.click()
    })
    expect(el.querySelector(`[data-paste-preview-body="${snippetId}"]`)?.textContent).toContain('pub fn step_15()')

    // Session isolation: create a second session and verify capsule does not leak
    const firstSessionId = useAppStore.getState().activeSessionId!
    await act(async () => {
      await useAppStore.getState().createNewSession()
    })
    expect(el.querySelectorAll('[data-paste-capsule]').length).toBe(0)

    // Switch back to first session: capsule is still there
    await act(async () => {
      await useAppStore.getState().selectSession(firstSessionId)
    })
    expect(el.querySelectorAll('[data-paste-capsule]').length).toBe(1)

    // Expand into input splices full text into textarea and removes capsule
    const expandBtn = el.querySelector<HTMLButtonElement>(`[data-paste-expand="${snippetId}"]`)!
    await act(async () => {
      expandBtn.click()
    })
    expect(el.querySelectorAll('[data-paste-capsule]').length).toBe(0)
    expect(el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!.value).toBe(longCode)

    // Clear textarea and test >= 1500 chars single-line collapse + delete + send with empty textarea
    await act(async () => {
      setTextareaValue(el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!, '')
    })
    const longChars = 'x'.repeat(1550)
    await act(async () => {
      dispatchPaste(el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!, longChars)
    })
    const charCapsule = el.querySelector<HTMLElement>('[data-paste-capsule]')!
    const charId = charCapsule.getAttribute('data-paste-capsule')!
    await act(async () => {
      el.querySelector<HTMLButtonElement>(`[data-paste-remove="${charId}"]`)!.click()
    })
    expect(el.querySelectorAll('[data-paste-capsule]').length).toBe(0)

    // Paste again with empty textarea and verify Send button is enabled & pressing Enter sends lossless content
    await act(async () => {
      dispatchPaste(el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!, longCode)
    })
    const sendBtn = el.querySelector<HTMLButtonElement>('[data-send-btn]')!
    expect(sendBtn.getAttribute('aria-disabled')).toBeNull()
    await act(async () => {
      el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }),
      )
    })
    await flush()

    expect(el.querySelectorAll('[data-paste-capsule]').length).toBe(0)
    const sentBubble = el.querySelector('[data-entry-kind="user_message"] .hx-md-user')
    expect(sentBubble?.textContent).toContain('pub fn step_0()')
    expect(sentBubble?.textContent).toContain('pub fn step_15()')
  })
})
