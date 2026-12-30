// V38-UI-IDE-CM6 Comprehensive Regression Suite (0 .skip/.only, 0 act warnings):
// 1. Step-0 / INV-V38-IDE-01 Benchmark: > 512 KiB file & 2 MiB single-line minified JSON < 50ms guard
// 2. INV-V38-IDE-02 ReDoS Guard: nested quantifiers, backreferences, >256-char cap, 5,000 match cap, live IdeFindBar
// 3. 40-Language Highlighting (dynamic Lezer .ts/.rs + shikiViewportPlugin .swift/.toml) & Markdown Preview
// 4. Diff Surface (⌥⌘D): inline/split switch, <760px downgrade, empty state, AI review/fix, Esc exit
// 5. ResizeHandle & Collapse (⇧⌘E): 160-420 bounds, snap 110, double-click 220, localStorage, persistent toggle
// 6. INV-V38-IDE-03 Scope Bucketing: WorkspaceScopeId isolation for tabs/active/drafts/sha/expanded/diffMode
// 7. INV-V38-KEY-01 ⇧⌘F Focus Scope: inside IDE vs outside vs open global modal
// 8. Tree CRUD, Two-Step Trash & Two-Stage Finder Drop (500ms hover expand, leave cleanup, CAS conflict & Toasts)
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { EditorView } from '@codemirror/view'
import { redo, undo } from '@codemirror/commands'
import type { CommitDroppedImportRequest } from '@hexagon/protocol-ts'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import i18n from '@/i18n'
import { bindingFor, formatBinding, isIdeWorkbenchSearchFocus, matches } from '@/keymap'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport'
import { TooltipProvider } from '@/components/ui/tooltip'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { IdeCodeSurface } from '@/components/views/IdeCodeSurface'
import { IdeDiffSurface } from '@/components/views/ide/IdeDiffSurface'
import { IdeDropConflictModal } from '@/components/views/ide/IdeDropConflictModal'
import { inspectLargeFileGuard, LARGE_FILE_MAX_BYTES, LARGE_FILE_MAX_LINE_CHARS } from '@/components/views/ide/largeFileGuard'
import { MAX_FIND_MATCHES, MAX_FIND_REGEX_LENGTH, validateSafeFindRegex } from '@/components/views/ide/regexSafety'
import { isProtectedTreeRelPath, validateInlineEntryName } from '@/components/views/ide/treeNamePolicy'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function waitForCondition(check: () => boolean, maxAttempts = 60): Promise<void> {
  for (let i = 0; i < maxAttempts; i += 1) {
    if (check()) return
    await act(async () => {
      await new Promise((r) => setTimeout(r, 10))
    })
  }
}

async function mountNode(node: React.ReactNode): Promise<HTMLDivElement> {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return host
}

async function bootstrapDemo(): Promise<{ sessionId: string; scopeId: string }> {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  const st = useAppStore.getState()
  const bound = st.sessions.find((s) => !s.archived && s.workspace.kind !== 'unbound')!
  await useAppStore.getState().selectSession(bound.session_id)
  const scopeId = bound.workspace.kind !== 'unbound' ? bound.workspace.scope_id : ''
  return { sessionId: bound.session_id, scopeId }
}

function setInputValue(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

beforeEach(async () => {
  localStorage.clear()
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  vi.useRealTimers()
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (host) {
    host.remove()
    host = null
  }
})

describe('1. Step-0 / INV-V38-IDE-01: Large-file (>512 KiB) & 2 MiB single-line minified JSON < 50ms guard', () => {
  it('triggers pure-text + word-wrap-off guardrail in < 50ms for both >512 KiB multi-line and 2 MiB single-line minified JSON', async () => {
    // 1a. > 512 KiB multi-line file
    const multiLineBig = 'const line = 1234567890;\n'.repeat(23_000) // ~575 KiB
    expect(multiLineBig.length).toBeGreaterThan(LARGE_FILE_MAX_BYTES)
    const t0 = performance.now()
    const resBig = inspectLargeFileGuard(multiLineBig)
    const elapsedBig = performance.now() - t0
    expect(resBig.active).toBe(true)
    expect(resBig.reason).toBe('file_size')
    expect(elapsedBig).toBeLessThan(50)

    // 1b. 2 MiB single-line minified JSON
    const item = '{"id":1,"name":"alpha","tags":["a","b","c"]},'
    const singleLine2MiB = `[${item.repeat(Math.ceil((2 * 1024 * 1024) / item.length))}0]`
    expect(singleLine2MiB.length).toBeGreaterThan(2 * 1024 * 1024)
    const t1 = performance.now()
    const resMinified = inspectLargeFileGuard(singleLine2MiB)
    const elapsedMinified = performance.now() - t1
    expect(resMinified.active).toBe(true)
    expect(resMinified.maxLineLength).toBeGreaterThan(LARGE_FILE_MAX_LINE_CHARS)
    expect(elapsedMinified).toBeLessThan(50)

    // 1c. Mount IdeCodeSurface with >16 KiB single-line JSON and wordWrap=true -> forces wrap=off & calm guard badge
    const longSingleLine = `{"minified":"${'x'.repeat(LARGE_FILE_MAX_LINE_CHARS + 512)}"}`
    const el = await mountNode(
      <IdeCodeSurface
        relPath="data/minified.json"
        value={longSingleLine}
        readOnly={false}
        wordWrap={true}
        highlightedLine={null}
        jumpTarget={null}
        onChange={() => {}}
        onSelectSnippet={() => {}}
        onSaveShortcut={() => {}}
      />,
    )
    await waitForCondition(() => el.querySelector('[data-ide-large-file-badge]') !== null)
    const surface = el.querySelector('[data-slot="ide-code-surface"]')!
    expect(surface.getAttribute('data-ide-surface-mode')).toBe('large-plain')
    expect(surface.getAttribute('data-ide-word-wrap')).toBe('off')
    expect(el.querySelector('[data-ide-large-file-badge]')).not.toBeNull()
  })

  it('B3: measures exact UTF-8 single-line bytes (6,000-char CJK triggers guard) and strips CR so exact 16,384 B ASCII + CRLF does not falsely trigger', () => {
    const cjkLine = '汉'.repeat(6_000) // 6,000 code units, 18,000 UTF-8 bytes > 16,384 B
    const cjkGuard = inspectLargeFileGuard(cjkLine)
    expect(cjkGuard.active).toBe(true)
    expect(cjkGuard.reason).toBe('long_line')
    expect(cjkGuard.maxLineLength).toBe(18_000)

    const exact16kCrlf = `${'a'.repeat(16_384)}\r\nnext line`
    const crlfGuard = inspectLargeFileGuard(exact16kCrlf)
    expect(crlfGuard.active).toBe(false)
    expect(crlfGuard.maxLineLength).toBe(16_384)
  })
})

describe('2. INV-V38-IDE-02: ReDoS Protection & Floating Find/Replace Bar', () => {
  it('B2: rejects nested/variable quantifiers, overlapping alternations, backreferences, high-density wildcards, and >256-char patterns with 0 false positives', () => {
    expect(validateSafeFindRegex('(a+)+')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('([a-z]+)*')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('(.*a){2,}')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('(a|aa)+')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('(foo)\\1+')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('(a?a)+')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('(a?){25}a{25}')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('.*.*.*.*.*x')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('.*.*')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('\\s+\\s+')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('\\w+\\w+')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('[a-z]+[a-z]+')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('(a)(\\1)+')).toEqual({ ok: false, reason: 'unsafe_backtracking' })
    expect(validateSafeFindRegex('a'.repeat(MAX_FIND_REGEX_LENGTH + 1))).toEqual({ ok: false, reason: 'too_long' })
    expect(validateSafeFindRegex('[unterminated')).toEqual({ ok: false, reason: 'invalid_syntax' })

    // R2-B1: Common developer regexes (including \s+.*, escaped parens & char classes with '+') pass with 0 false positives
    expect(validateSafeFindRegex('TODO:\\s+.*')).toEqual({ ok: true })
    expect(validateSafeFindRegex('import\\s+.*')).toEqual({ ok: true })
    expect(validateSafeFindRegex('function\\s+\\w+\\(')).toEqual({ ok: true })
    expect(validateSafeFindRegex('https?://\\S+')).toEqual({ ok: true })
    expect(validateSafeFindRegex('foo\\d+bar')).toEqual({ ok: true })
    expect(validateSafeFindRegex('export\\s+const\\s+\\w+')).toEqual({ ok: true })
    expect(validateSafeFindRegex('(foo|bar)+')).toEqual({ ok: true })
    expect(validateSafeFindRegex('\\(foo\\)+')).toEqual({ ok: true })
    expect(validateSafeFindRegex('[a+]+')).toEqual({ ok: true })
  })

  it('drives CM6 SearchQuery via floating IdeFindBar without mounting default bottom panel, blocks ReDoS, and caps matches at 5,000', async () => {
    const repeated = 'alpha beta alpha\n'.repeat(2_600) // 5,200 occurrences of "alpha"
    const changes: string[] = []
    const el = await mountNode(
      <IdeCodeSurface
        relPath="src/search.ts"
        value={repeated}
        readOnly={false}
        highlightedLine={null}
        jumpTarget={null}
        onChange={(next) => changes.push(next)}
        onSelectSnippet={() => {}}
        onSaveShortcut={() => {}}
      />,
    )
    await waitForCondition(() => el.querySelector('.cm-editor') !== null)
    const cmEditor = el.querySelector<HTMLElement>('.cm-editor')!
    const view = EditorView.findFromDOM(cmEditor)!

    // Open Find+Replace bar via Alt+Mod+F (matching platform Mod key cleanly)
    const isMacEnv = /Mac|iPhone|iPad/.test(navigator.userAgent)
    await act(async () => {
      view.contentDOM.dispatchEvent(
        new KeyboardEvent('keydown', {
          key: 'f',
          code: 'KeyF',
          metaKey: isMacEnv,
          ctrlKey: !isMacEnv,
          altKey: true,
          bubbles: true,
        }),
      )
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-find-bar"]') !== null)
    // Default CM6 bottom search panel is NEVER mounted
    expect(el.querySelector('.cm-panel.cm-search')).toBeNull()

    const findInput = el.querySelector<HTMLInputElement>('[data-ide-find-input]')!
    // Search "alpha" -> capped at 5,000 matches with truncation warning
    await act(async () => {
      setInputValue(findInput, 'alpha')
    })
    await waitForCondition(() => (el.querySelector('[data-ide-find-count]')?.textContent ?? '').includes(String(MAX_FIND_MATCHES)))
    expect(el.querySelector('[data-ide-find-warning="truncated"]')).not.toBeNull()

    // Enable regex toggle and type ReDoS pattern `(a+)+` -> rejected safely before SearchQuery
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-find-opt="regex"]')!.click()
    })
    await act(async () => {
      setInputValue(findInput, '(a+)+')
    })
    await waitForCondition(() => el.querySelector('[data-ide-find-warning="unsafe_backtracking"]') !== null)
    expect(el.querySelector('[data-ide-find-warning="unsafe_backtracking"]')).not.toBeNull()

    // Disable regex, search "beta", replace one -> updates document
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-find-opt="regex"]')!.click()
    })
    await act(async () => {
      setInputValue(findInput, 'beta')
    })
    const replaceInput = el.querySelector<HTMLInputElement>('[data-ide-replace-input]')!
    await act(async () => {
      setInputValue(replaceInput, 'gamma')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-find-next]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-replace-one]')!.click()
    })
    expect(changes.some((c) => c.includes('gamma'))).toBe(true)

    // Esc closes find bar cleanly
    await act(async () => {
      findInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(el.querySelector('[data-slot="ide-find-bar"]')).toBeNull()
  })
})

describe('3. 40-Language Highlighting (Lezer + shikiViewportPlugin) & Markdown Preview', () => {
  it('highlights dynamic Lezer (.ts, .rs) and visible-range Shiki (.swift, .toml) with .hx-tk-* classes and preserves Markdown preview', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/app.ts', 'export const answer: number = 42\n')
    demo.upsertDemoWorkspaceFileForTest('src/lib.rs', 'pub fn add(a: i32, b: i32) -> i32 { a + b }\n')
    demo.upsertDemoWorkspaceFileForTest('ios/View.swift', 'import SwiftUI\nstruct AppView { let name = "hex" }\n')
    demo.upsertDemoWorkspaceFileForTest('Cargo.toml', '[package]\nname = "hexagon"\nversion = "3.8.0"\n')
    demo.upsertDemoWorkspaceFileForTest('README.md', '# Hexagon IDE\n\nPreview preserved.\n')

    await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/app.ts')
    const el = await mountNode(<IdeEditorPane />)

    // Dynamic Lezer TypeScript
    await waitForCondition(() => el.querySelector('.cm-content .hx-tk-k') !== null)
    expect(el.querySelector('.cm-content .hx-tk-k')).not.toBeNull()

    // Dynamic Lezer Rust
    await act(async () => {
      await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/lib.rs')
    })
    await waitForCondition(() => el.querySelector('[data-ide-lang-badge="rust"]') !== null && el.querySelector('.cm-content .hx-tk-k') !== null)
    expect(el.querySelector('.cm-content .hx-tk-k')).not.toBeNull()

    // Non-Lezer Shiki visible-viewport Swift & TOML
    await act(async () => {
      await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'ios/View.swift')
    })
    await waitForCondition(() => el.querySelector('[data-ide-lang-badge="swift"]') !== null && el.querySelector('.cm-content .hx-tk-s') !== null)
    expect(el.querySelector('.cm-content .hx-tk-k')).not.toBeNull()

    await act(async () => {
      await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'Cargo.toml')
    })
    await waitForCondition(() => el.querySelector('[data-ide-lang-badge="toml"]') !== null && el.querySelector('.cm-content .hx-tk-s') !== null)
    expect(el.querySelector('.cm-content .hx-tk-s')).not.toBeNull()

    // Markdown defaults to Preview
    await act(async () => {
      await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'README.md')
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-markdown-preview"]') !== null)
    expect(el.querySelector('[data-slot="ide-markdown-preview"] h1')?.textContent).toBe('Hexagon IDE')
  })
})

describe('4. Diff Surface (⌥⌘D): Inline/Split, <760px downgrade, Empty State & AI Review', () => {
  it('supports inline/split toggle, auto-downgrades below 760px, handles empty state, and routes AI review to Composer', async () => {
    const prompts: string[] = []
    let closedCount = 0
    const diffEntry = {
      relative_path: 'src/demo.ts',
      added_lines: 1,
      removed_lines: 1,
      binary: false,
      hunks: [
        {
          hunk_id: 'h1',
          header: '@@ -1,1 +1,1 @@',
          lines: [
            { kind: 'removed' as const, old_line: 1, new_line: null, text: 'export const x = 1' },
            { kind: 'added' as const, old_line: null, new_line: 1, text: 'export const x = 2' },
          ],
        },
      ],
      current_sha256: 'a'.repeat(64),
    }

    const el = await mountNode(
      <IdeDiffSurface
        relPath="src/demo.ts"
        modifiedContent="export const x = 2"
        gitDiffEntry={diffEntry}
        checkpointDiffEntry={null}
        onAskAiReview={(p) => prompts.push(p)}
        onClose={() => {
          closedCount += 1
        }}
      />,
    )

    const diffRoot = el.querySelector<HTMLElement>('[data-slot="ide-diff-surface"]')!
    expect(diffRoot.getAttribute('data-ide-diff-layout')).toBe('inline')
    expect(el.querySelector('[data-ide-diff-stats]')?.textContent).toContain('+1')
    expect(el.querySelector('[data-ide-diff-stats]')?.textContent).toContain('-1')

    // Switch to side-by-side when wide (default initial containerWidth = 960 >= 760)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-diff-layout-btn="split"]')!.click()
    })
    expect(diffRoot.getAttribute('data-ide-diff-layout')).toBe('split')

    // Ask AI review inserts diff excerpt
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-diff-ask-ai]')!.click()
    })
    expect(prompts.length).toBe(1)
    expect(prompts[0]).toContain('src/demo.ts')
    expect(prompts[0]).toContain('+export const x = 2')

    // Escape exits diff back to editor
    await act(async () => {
      diffRoot.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(closedCount).toBe(1)

    // Unmount and verify narrow (<760px) auto-downgrade + empty diff state
    await act(async () => {
      root!.unmount()
    })
    root = null
    host!.remove()
    host = null

    const elNarrowEmpty = await mountNode(
      <IdeDiffSurface
        relPath="src/clean.ts"
        modifiedContent="export const clean = true"
        gitDiffEntry={{ relative_path: 'src/clean.ts', added_lines: 0, removed_lines: 0, binary: false, hunks: [], current_sha256: null }}
        checkpointDiffEntry={null}
        onAskAiReview={() => {}}
        onClose={() => {}}
      />,
    )
    expect(elNarrowEmpty.querySelector('[data-slot="ide-diff-empty"]')).not.toBeNull()
  })

  it('auto-downgrades split layout to inline when ResizeObserver reports width < 760px', async () => {
    const roCallbacks: ResizeObserverCallback[] = []
    const OrigRO = globalThis.ResizeObserver
    globalThis.ResizeObserver = class MockRO {
      constructor(cb: ResizeObserverCallback) {
        roCallbacks.push(cb)
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver

    try {
      const el = await mountNode(
        <IdeDiffSurface
          relPath="src/narrow.ts"
          modifiedContent="const a = 2"
          gitDiffEntry={{
            relative_path: 'src/narrow.ts',
            added_lines: 1,
            removed_lines: 1,
            binary: false,
            hunks: [
              {
                hunk_id: 'h1',
                header: '@@ -1,1 +1,1 @@',
                lines: [
                  { kind: 'removed', old_line: 1, new_line: null, text: 'const a = 1' },
                  { kind: 'added', old_line: null, new_line: 1, text: 'const a = 2' },
                ],
              },
            ],
          }}
          checkpointDiffEntry={null}
          onAskAiReview={() => {}}
          onClose={() => {}}
        />,
      )
      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-ide-diff-layout-btn="split"]')!.click()
      })
      const diffRoot = el.querySelector<HTMLElement>('[data-slot="ide-diff-surface"]')!
      expect(diffRoot.getAttribute('data-ide-diff-layout')).toBe('split')

      await act(async () => {
        for (const cb of roCallbacks) {
          cb([{ contentRect: { width: 640 } } as ResizeObserverEntry], {} as ResizeObserver)
        }
      })
      expect(diffRoot.getAttribute('data-ide-diff-layout')).toBe('inline')
      const splitBtn = el.querySelector<HTMLButtonElement>('[data-ide-diff-layout-btn="split"]')!
      expect(splitBtn.getAttribute('aria-disabled')).toBe('true')
      await act(async () => {
        splitBtn.click()
      })
      expect(diffRoot.getAttribute('data-ide-diff-layout')).toBe('inline')
    } finally {
      globalThis.ResizeObserver = OrigRO
    }
  })
})

describe('5. ResizeHandle & Collapse (⇧⌘E): Bounds, Snap 110, Double-Click 220 & localStorage', () => {
  it('enforces 160-420 bounds, persists width & collapse state, resets to 220 on double-click, and keeps toggle button visible when collapsed', async () => {
    await bootstrapDemo()
    const el = await mountNode(<IdeEditorPane />)

    const treeAside = () => el.querySelector<HTMLElement>('[data-slot="ide-file-tree"]')
    const toggleBtn = () => el.querySelector<HTMLButtonElement>('[data-ide-toggle-tree-btn]')
    const sep = () => el.querySelector<HTMLElement>('[data-slot="resize-handle"]')

    expect(treeAside()?.style.width).toBe('220px')
    expect(sep()?.getAttribute('aria-valuemin')).toBe('160')
    expect(sep()?.getAttribute('aria-valuemax')).toBe('420')

    // Keyboard End -> 420, Home -> 160
    await act(async () => {
      sep()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'End', bubbles: true }))
    })
    expect(treeAside()?.style.width).toBe('420px')
    expect(localStorage.getItem('hexagon.ide.treeWidth')).toBe('420')

    await act(async () => {
      sep()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Home', bubbles: true }))
    })
    expect(treeAside()?.style.width).toBe('160px')
    expect(localStorage.getItem('hexagon.ide.treeWidth')).toBe('160')

    // Pointer drag into snap <= 110 collapses tree and remembers pre-collapse width (160)
    const hitArea = sep()!.querySelector<HTMLElement>('.cursor-col-resize')!
    await act(async () => {
      hitArea.dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientX: 160, bubbles: true }))
      window.dispatchEvent(new PointerEvent('pointermove', { clientX: 90, bubbles: true }))
      window.dispatchEvent(new PointerEvent('pointerup', { clientX: 90, bubbles: true }))
    })
    expect(treeAside()).toBeNull()
    expect(localStorage.getItem('hexagon.ide.treeCollapsed')).toBe('true')
    expect(localStorage.getItem('hexagon.ide.treeWidth')).toBe('160')
    // Persistent top-left collapse/expand button remains visible when tree is collapsed
    expect(toggleBtn()).not.toBeNull()

    // Click persistent button expands tree back to remembered width (160)
    await act(async () => {
      toggleBtn()!.click()
    })
    expect(treeAside()?.style.width).toBe('160px')
    expect(localStorage.getItem('hexagon.ide.treeCollapsed')).toBe('false')

    // Double-click separator resets to default 220px
    const hitArea2 = sep()!.querySelector<HTMLElement>('.cursor-col-resize')!
    await act(async () => {
      hitArea2.dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientX: 160, bubbles: true }))
      window.dispatchEvent(new PointerEvent('pointerup', { clientX: 160, bubbles: true }))
      hitArea2.dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientX: 160, bubbles: true }))
      window.dispatchEvent(new PointerEvent('pointerup', { clientX: 160, bubbles: true }))
    })
    expect(treeAside()?.style.width).toBe('220px')
    expect(localStorage.getItem('hexagon.ide.treeWidth')).toBe('220')
  })
})

describe('6. INV-V38-IDE-03: Scope-Bucketed IDE State Isolation', () => {
  it('isolates ideOpenTabs, ideActivePath, ideDraftsByPath, ideShaByPath, ideExpandedDirs, and ideDiffMode across WorkspaceScopeId switches', async () => {
    const { scopeId: scopeA } = await bootstrapDemo()
    const scopeB = `git-${'b'.repeat(64)}`

    // Seed Scope A state
    useAppStore.getState().syncIdeWorkspaceScope(scopeA)
    useAppStore.setState({
      ideOpenTabs: ['src/alpha.ts'],
      ideActivePath: 'src/alpha.ts',
      ideContentByPath: { 'src/alpha.ts': 'const a = 1' },
      ideDraftsByPath: { 'src/alpha.ts': 'const a = 1 // unsaved draft in A' },
      ideShaByPath: { 'src/alpha.ts': '1'.repeat(64) },
      ideExpandedDirs: { src: true },
      ideDiffMode: true,
    })

    // Switch to Scope B -> Scope A state saved; Scope B starts clean
    useAppStore.getState().syncIdeWorkspaceScope(scopeB)
    let st = useAppStore.getState()
    expect(st.ideActiveScopeId).toBe(scopeB)
    expect(st.ideOpenTabs).toEqual([])
    expect(st.ideActivePath).toBeNull()
    expect(st.ideDraftsByPath['src/alpha.ts']).toBeUndefined()
    expect(st.ideExpandedDirs).toEqual({})
    expect(st.ideDiffMode).toBe(false)

    // Edit in Scope B
    useAppStore.setState({
      ideOpenTabs: ['crates/main.rs'],
      ideActivePath: 'crates/main.rs',
      ideContentByPath: { 'crates/main.rs': 'fn main() {}' },
      ideDraftsByPath: { 'crates/main.rs': 'fn main() { /* B draft */ }' },
      ideShaByPath: { 'crates/main.rs': '2'.repeat(64) },
      ideExpandedDirs: { crates: true },
      ideDiffMode: false,
    })

    // Switch back to Scope A -> 100% restored with ZERO draft loss and ZERO Scope B leakage!
    useAppStore.getState().syncIdeWorkspaceScope(scopeA)
    st = useAppStore.getState()
    expect(st.ideOpenTabs).toEqual(['src/alpha.ts'])
    expect(st.ideActivePath).toBe('src/alpha.ts')
    expect(st.ideDraftsByPath['src/alpha.ts']).toBe('const a = 1 // unsaved draft in A')
    expect(st.ideDraftsByPath['crates/main.rs']).toBeUndefined()
    expect(st.ideShaByPath['src/alpha.ts']).toBe('1'.repeat(64))
    expect(st.ideExpandedDirs).toEqual({ src: true })
    expect(st.ideDiffMode).toBe(true)

    // Switch back to Scope B -> Scope B draft intact too!
    useAppStore.getState().syncIdeWorkspaceScope(scopeB)
    st = useAppStore.getState()
    expect(st.ideOpenTabs).toEqual(['crates/main.rs'])
    expect(st.ideDraftsByPath['crates/main.rs']).toBe('fn main() { /* B draft */ }')
    expect(st.ideExpandedDirs).toEqual({ crates: true })
  })
})

describe('7. INV-V38-KEY-01: Focus-Scoped ⇧⌘F Arbitration & 5 New IDE Bindings', () => {
  it('registers all 5 zero-conflict IDE bindings including ctrl+G and routes ⇧⌘F deterministically by focus scope', async () => {
    expect(bindingFor('ideToggleTree')).toBe('shift+mod+E')
    expect(bindingFor('ideToggleDiff')).toBe('alt+mod+D')
    expect(bindingFor('ideQuickOpen')).toBe('mod+P')
    expect(bindingFor('ideGotoLine')).toBe('ctrl+G')
    expect(bindingFor('ideSendSelectionToAi')).toBe('shift+mod+L')
    expect(formatBinding('ctrl+G', true)).toBe('⌃G')
    expect(formatBinding('ctrl+G', false)).toBe('Ctrl+G')
    expect(matches(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true }), 'ctrl+G', true)).toBe(true)
    expect(matches(new KeyboardEvent('keydown', { key: 'g', metaKey: true }), 'ctrl+G', true)).toBe(false)

    await bootstrapDemo()
    const el = await mountNode(<IdeEditorPane />)
    const filterInput = el.querySelector<HTMLInputElement>('[data-ide-tree-filter]')!
    expect(el.querySelector('[data-hex-ide-workbench="true"]')).not.toBeNull()

    // 7a. Focus inside IDE workbench (no modal) -> ⇧⌘F routes to IDE search and prevents global history search
    const beforeNonce = useAppStore.getState().ideSearchFocusNonce
    filterInput.focus()
    expect(isIdeWorkbenchSearchFocus(document.activeElement, false)).toBe(true)
    const isMacEnv = bindingFor('searchHistory').includes('mod') && /Mac|iPhone|iPad/.test(navigator.userAgent)
    const shiftModF = new KeyboardEvent('keydown', {
      key: 'f',
      shiftKey: true,
      metaKey: isMacEnv,
      ctrlKey: !isMacEnv,
      bubbles: true,
      cancelable: true,
    })
    await act(async () => {
      window.dispatchEvent(shiftModF)
    })
    expect(shiftModF.defaultPrevented).toBe(true)
    expect(useAppStore.getState().ideSearchFocusNonce).toBe(beforeNonce + 1)

    // 7b. Focus outside IDE workbench -> does NOT intercept ⇧⌘F (global history search runs untouched)
    const outsideBtn = document.createElement('button')
    document.body.appendChild(outsideBtn)
    outsideBtn.focus()
    expect(isIdeWorkbenchSearchFocus(document.activeElement, false)).toBe(false)
    const outsideEv = new KeyboardEvent('keydown', {
      key: 'f',
      shiftKey: true,
      metaKey: isMacEnv,
      ctrlKey: !isMacEnv,
      bubbles: true,
      cancelable: true,
    })
    const nonceBeforeOutside = useAppStore.getState().ideSearchFocusNonce
    await act(async () => {
      window.dispatchEvent(outsideEv)
    })
    expect(outsideEv.defaultPrevented).toBe(false)
    expect(useAppStore.getState().ideSearchFocusNonce).toBe(nonceBeforeOutside)
    outsideBtn.remove()

    // 7c. Open global modal while focus is inside IDE -> does NOT hijack ⇧⌘F
    filterInput.focus()
    useAppStore.setState({ commandPaletteOpen: true })
    const modalEv = new KeyboardEvent('keydown', {
      key: 'f',
      shiftKey: true,
      metaKey: isMacEnv,
      ctrlKey: !isMacEnv,
      bubbles: true,
      cancelable: true,
    })
    await act(async () => {
      window.dispatchEvent(modalEv)
    })
    expect(modalEv.defaultPrevented).toBe(false)
    expect(useAppStore.getState().ideSearchFocusNonce).toBe(nonceBeforeOutside)
    useAppStore.setState({ commandPaletteOpen: false })
  })
})

describe('8. Tree CRUD, Native Two-Step Trash & Two-Stage Finder Drop', () => {
  it('validates inline names (forbids /, .., .git, duplicate), executes create/rename, and runs two-step Trash closing invalidated tabs', async () => {
    expect(validateInlineEntryName('', ['a.ts'])).toEqual({ ok: false, error: 'empty' })
    expect(validateInlineEntryName('a/b.ts', ['a.ts'])).toEqual({ ok: false, error: 'invalid_chars' })
    expect(validateInlineEntryName('..', ['a.ts'])).toEqual({ ok: false, error: 'invalid_chars' })
    expect(validateInlineEntryName('.git', ['a.ts'])).toEqual({ ok: false, error: 'protected' })
    expect(validateInlineEntryName('a.ts', ['a.ts'])).toEqual({ ok: false, error: 'duplicate' })
    // N2: Desktop files.rs parity (C1 controls, colon, bidi/zero-width, >255 UTF-8 bytes)
    expect(validateInlineEntryName('bad\u0085name.ts', [])).toEqual({ ok: false, error: 'invalid_chars' })
    expect(validateInlineEntryName('bad:name.ts', [])).toEqual({ ok: false, error: 'invalid_chars' })
    expect(validateInlineEntryName('bad\u202etxt', [])).toEqual({ ok: false, error: 'invalid_chars' })
    expect(validateInlineEntryName('汉'.repeat(86), [])).toEqual({ ok: false, error: 'invalid_chars' })
    expect(isProtectedTreeRelPath('.git')).toBe(true)
    expect(isProtectedTreeRelPath('.git/config')).toBe(true)
    expect(isProtectedTreeRelPath('')).toBe(true)
    expect(isProtectedTreeRelPath('src/app.ts')).toBe(false)

    const { sessionId, scopeId } = await bootstrapDemo()
    const el = await mountNode(<IdeEditorPane />)
    await waitForCondition(() => el.querySelectorAll('[data-ide-tree-item]').length > 0)

    // Create file via tree toolbar inline input -> validate invalid name first, then valid name
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-tree-new-file]')!.click()
    })
    const inlineInp = el.querySelector<HTMLInputElement>('[data-ide-inline-input="create_file"]')!
    expect(inlineInp).not.toBeNull()
    await act(async () => {
      setInputValue(inlineInp, '../escape.ts')
    })
    expect(el.querySelector('[data-ide-inline-error]')).not.toBeNull()

    await act(async () => {
      setInputValue(inlineInp, 'hello-v38.ts')
    })
    await act(async () => {
      inlineInp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    await waitForCondition(() => el.querySelector('[data-ide-tree-item="hello-v38.ts"]') !== null)
    expect(useAppStore.getState().ideOpenTabs).toContain('hello-v38.ts')

    // Rename via context menu
    const fileBtn = el.querySelector<HTMLButtonElement>('[data-ide-tree-item="hello-v38.ts"]')!
    await act(async () => {
      fileBtn.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, clientX: 50, clientY: 50 }))
    })
    expect(el.querySelector('[data-slot="ide-tree-context-menu"]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-ctx-action="rename"]')!.click()
    })
    const renameInp = el.querySelector<HTMLInputElement>('[data-ide-inline-input="rename"]')!
    await act(async () => {
      setInputValue(renameInp, 'renamed-v38.ts')
    })
    await act(async () => {
      renameInp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    await waitForCondition(() => el.querySelector('[data-ide-tree-item="renamed-v38.ts"]') !== null)
    expect(useAppStore.getState().ideOpenTabs).toContain('renamed-v38.ts')
    expect(useAppStore.getState().ideOpenTabs).not.toContain('hello-v38.ts')

    // Two-Step Trash on non-empty directory `src` -> shows descendant count, confirms, closes invalidated tabs
    await act(async () => {
      await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/main.ts').catch(() => {})
    })
    const dirBtn = el.querySelector<HTMLButtonElement>('[data-ide-tree-item="src"]')!
    await act(async () => {
      dirBtn.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, clientX: 40, clientY: 40 }))
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-ctx-action="trash"]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-trash-confirm-modal"]') !== null)
    expect(el.querySelector('[data-ide-trash-path]')?.textContent).toBe('src')
    expect(el.querySelector('[data-ide-trash-descendants]')).not.toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-trash-confirm]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-ide-tree-item="src"]') === null)
    expect(useAppStore.getState().ideOpenTabs.some((p) => p === 'src' || p.startsWith('src/'))).toBe(false)
  })

  it('handles hex://native-drag-hover 500ms folder auto-expand + leave cleanup, conflict modal (KeepBoth/Overwrite+CAS/Skip + apply-all), and honest Toasts', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('drop-existing-1.txt', 'original-1')
    demo.upsertDemoWorkspaceFileForTest('drop-existing-2.txt', 'original-2')
    const el = await mountNode(<IdeEditorPane />)
    await waitForCondition(() => el.querySelector('[data-ide-tree-item="src"]') !== null)

    // 8a. Hover over collapsed folder `src` for 500ms -> auto-expands, then `leave` clears highlight
    const srcBtn = el.querySelector<HTMLButtonElement>('[data-ide-tree-item="src"]')!
    const origElemFromPoint = document.elementFromPoint
    document.elementFromPoint = () => srcBtn
    vi.useFakeTimers()
    try {
      await act(async () => {
        demo.emitDemoNativeDragHoverForTest({ phase: 'enter', x: 40, y: 80 })
      })
      expect(srcBtn.getAttribute('data-ide-drop-hover')).toBe('true')
      expect(useAppStore.getState().ideExpandedDirs['src']).not.toBe(true)

      await act(async () => {
        vi.advanceTimersByTime(520)
      })
      expect(useAppStore.getState().ideExpandedDirs['src']).toBe(true)

      await act(async () => {
        demo.emitDemoNativeDragHoverForTest({ phase: 'leave', x: 0, y: 0 })
      })
      expect(srcBtn.getAttribute('data-ide-drop-hover')).toBeNull()
      expect(el.querySelector('[data-slot="ide-drop-hover-pill"]')).toBeNull()
    } finally {
      vi.useRealTimers()
      document.elementFromPoint = origElemFromPoint
    }

    // 8b. Stage 2-file conflict with skipped protected/symlink count -> choose KeepBoth + apply-to-remaining -> info summary Toast
    await act(async () => {
      demo.stageDemoDroppedImportForTest({
        sessionId,
        scopeId,
        targetRelDir: '',
        files: [
          { name: 'drop-existing-1.txt', contentUtf8: 'incoming-1' },
          { name: 'drop-existing-2.txt', contentUtf8: 'incoming-2' },
        ],
        skippedProtectedCount: 1,
        skippedSymlinkCount: 1,
      })
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-drop-conflict-modal"]') !== null)
    await act(async () => {
      el.querySelector<HTMLInputElement>('[data-ide-drop-apply-all]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-drop-choice="keep_both"]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-drop-conflict-modal"]') === null)
    const toastsAfterKeepBoth = useAppStore.getState().toasts
    expect(toastsAfterKeepBoth.some((t) => t.tone === 'info' && t.text.includes('2'))).toBe(true)

    // 8c. Stage conflict, mutate file externally before clicking Overwrite -> CAS conflict aborts overwrite and shows error Toast preserving original!
    await act(async () => {
      demo.stageDemoDroppedImportForTest({
        sessionId,
        scopeId,
        targetRelDir: '',
        files: [{ name: 'drop-existing-1.txt', contentUtf8: 'malicious-overwrite' }],
      })
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-drop-conflict-modal"]') !== null)
    // External concurrent edit changes SHA-256 on disk during modal!
    demo.upsertDemoWorkspaceFileForTest('drop-existing-1.txt', 'concurrent-external-edit')
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-drop-choice="overwrite"]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-drop-conflict-modal"]') === null)
    const toastsAfterCas = useAppStore.getState().toasts
    expect(toastsAfterCas.some((t) => t.tone === 'err' && t.code === 'conflict')).toBe(true)
    const readCheck = await demo.query({ op: 'read_workspace_file', session_id: sessionId, scope_id: scopeId, rel_path: 'drop-existing-1.txt', max_bytes: 4096 })
    expect(readCheck.op === 'workspace_file_content' && readCheck.file.content_utf8).toBe('concurrent-external-edit')

    // N6: Conflict Skip leaves existing file intact without adding a duplicate copy
    await act(async () => {
      demo.stageDemoDroppedImportForTest({
        sessionId,
        scopeId,
        targetRelDir: '',
        files: [{ name: 'drop-existing-1.txt', contentUtf8: 'should-be-skipped' }],
      })
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-drop-conflict-modal"]') !== null)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-drop-choice="skip"]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-drop-conflict-modal"]') === null)
    const afterSkip = await demo.query({ op: 'read_workspace_file', session_id: sessionId, scope_id: scopeId, rel_path: 'drop-existing-1.txt', max_bytes: 4096 })
    expect(afterSkip.op === 'workspace_file_content' && afterSkip.file.content_utf8).toBe('concurrent-external-edit')
  })
})

describe('9. R2 Hardening Regressions (B1, B4, B5, B6, B7, B8 & N6 Undo/Redo)', () => {
  it('B1 + B8 + N6: survives Diff (⌥⌘D) unmount/remount with working ⌘F, ⌥Z, selection pill blur/click, Esc exit from Diff, and ⌘Z/⇧⌘Z undo/redo', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/lifecycle.ts', 'export const alpha = 1\nexport const beta = 2\n')
    await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/lifecycle.ts')
    const el = await mountNode(<IdeEditorPane />)
    await waitForCondition(() => el.querySelector('.cm-editor') !== null)

    // Toggle Diff via toolbar button, then exit via Escape (B8)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-toggle-diff-btn]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-diff-surface"]') !== null)
    expect(useAppStore.getState().ideDiffMode).toBe(true)

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    await waitForCondition(() => el.querySelector('.cm-editor') !== null)
    expect(useAppStore.getState().ideDiffMode).toBe(false)

    // After returning from Diff (remounted Cm6CodeSurface), verify ⌘F, ⌥Z, undo/redo, and selection pill all work (B1)
    const isMacEnv = /Mac|iPhone|iPad/.test(navigator.userAgent)
    const cmEditor = el.querySelector<HTMLElement>('.cm-editor')!
    const view = EditorView.findFromDOM(cmEditor)!

    // ⌘F opens floating IdeFindBar cleanly on remounted editor
    await act(async () => {
      view.contentDOM.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'f', code: 'KeyF', metaKey: isMacEnv, ctrlKey: !isMacEnv, bubbles: true }),
      )
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-find-bar"]') !== null)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-find-close]')!.click()
    })
    expect(el.querySelector('[data-slot="ide-find-bar"]')).toBeNull()

    // ⌥Z toggles word wrap cleanly on remounted editor
    expect(el.querySelector('[data-slot="ide-code-surface"]')?.getAttribute('data-ide-word-wrap')).toBe('off')
    await act(async () => {
      view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'z', code: 'KeyZ', altKey: true, bubbles: true }))
    })
    expect(el.querySelector('[data-slot="ide-code-surface"]')?.getAttribute('data-ide-word-wrap')).toBe('on')

    // Undo/Redo (⌘Z / ⇧⌘Z) works cleanly on remounted CM6 EditorView
    await act(async () => {
      view.contentDOM.blur()
      view.dispatch({ changes: { from: 0, to: 6, insert: 'const ' } })
    })
    expect(view.state.doc.toString().startsWith('const  const alpha')).toBe(true)
    await act(async () => {
      undo(view)
    })
    expect(view.state.doc.toString().startsWith('export const alpha')).toBe(true)
    await act(async () => {
      redo(view)
    })
    expect(view.state.doc.toString().startsWith('const  const alpha')).toBe(true)

    // Selection pill appears on mouseup selection, action works on click, and hides on editor blur (B8)
    await act(async () => {
      view.dispatch({ selection: { anchor: 0, head: 12 } })
      view.contentDOM.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }))
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-selection-pill"]') !== null)
    expect(el.querySelector('[data-slot="ide-selection-pill"]')).not.toBeNull()

    // Clicking quote pill button works before blur
    await act(async () => {
      const btn = el.querySelector<HTMLButtonElement>('[data-ide-pill-quote]')!
      btn.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }))
      btn.click()
    })
    expect(el.querySelector('[data-slot="ide-selection-pill"]')).toBeNull()

    // Show pill again and verify editor blur hides it
    await act(async () => {
      view.contentDOM.focus()
      view.dispatch({ selection: { anchor: 0, head: 12 } })
      view.contentDOM.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }))
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-selection-pill"]') !== null)
    await act(async () => {
      view.contentDOM.blur()
      view.contentDOM.dispatchEvent(new FocusEvent('blur', { bubbles: false }))
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-selection-pill"]') === null)
    expect(el.querySelector('[data-slot="ide-selection-pill"]')).toBeNull()
  })

  it('B4: 500-conflict batch with applyToRemaining stays strictly < 52 KiB and default_action="overwrite" enforces CAS', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    const sha = 'a'.repeat(64)
    const conflicts500 = Array.from({ length: 500 }, (_, i) => ({
      rel_path: `dir/sub_${i}/file_${i}.tsx`,
      expected_sha256: sha,
      is_dir: false,
    }))
    let capturedReq: CommitDroppedImportRequest | null = null
    const el = await mountNode(
      <IdeDropConflictModal
        staged={{
          batch_id: 'batch-500',
          session_id: sessionId,
          scope_id: scopeId,
          target_rel_dir: '',
          auto_committed: false,
          imported_count: 0,
          conflicts: conflicts500,
          skipped_protected_count: 0,
          skipped_symlink_count: 0,
          expires_at_ms: Date.now() + 120_000,
        }}
        onCommit={(req) => {
          capturedReq = req
        }}
        onCancel={() => {}}
      />,
    )
    // Decide item 0 individually, then check applyToRemaining on item 1 -> only 1 sparse override + default_action!
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-drop-choice="skip"]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLInputElement>('[data-ide-drop-apply-all]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-drop-choice="overwrite"]')!.click()
    })
    expect(capturedReq).not.toBeNull()
    expect(capturedReq!.default_action).toBe('overwrite')
    expect(capturedReq!.overrides).toHaveLength(1)
    const byteLen = new TextEncoder().encode(JSON.stringify(capturedReq)).byteLength
    expect(byteLen).toBeLessThan(52 * 1024)

    // Verify demoCommitDroppedImport enforces CAS on default_action='overwrite' (with 0 overrides)
    demo.upsertDemoWorkspaceFileForTest('cas-default.txt', 'v1')
    const staged = demo.stageDemoDroppedImportForTest({
      sessionId,
      scopeId,
      targetRelDir: '',
      files: [{ name: 'cas-default.txt', contentUtf8: 'incoming-overwrite' }],
    })
    // External concurrent edit invalidates Stage 1 SHA before commit
    demo.upsertDemoWorkspaceFileForTest('cas-default.txt', 'v2-external')
    const res = await demo.commitDroppedImport({
      batch_id: staged.batch_id,
      session_id: sessionId,
      scope_id: scopeId,
      default_action: 'overwrite',
      overrides: [],
    })
    expect(res.conflict_aborted_paths).toEqual(['cas-default.txt'])
    const disk = await demo.query({ op: 'read_workspace_file', session_id: sessionId, scope_id: scopeId, rel_path: 'cas-default.txt', max_bytes: 4096 })
    expect(disk.op === 'workspace_file_content' && disk.file.content_utf8).toBe('v2-external')
  })

  it('B5 + B6: scope-guards async rename/trash across worktree switches, clears bucket on unbindWorkspace, and refreshes/expands subdirectory drops', async () => {
    const { sessionId, scopeId: scopeA } = await bootstrapDemo()
    const scopeB = `git-${'c'.repeat(64)}`
    demo.upsertDemoWorkspaceFileForTest('shared.ts', 'scope-A-content')

    useAppStore.getState().syncIdeWorkspaceScope(scopeA)
    await useAppStore.getState().openWorkspaceFile(sessionId, scopeA, 'shared.ts')
    useAppStore.getState().updateIdeDraft('shared.ts', 'draft-in-A')

    // Delay rename_workspace_entry in flight while user switches to Worktree B
    const origCommand = demo.command.bind(demo)
    let releaseRename!: () => void
    const renameGate = new Promise<void>((resolve) => {
      releaseRename = resolve
    })
    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'rename_workspace_entry') await renameGate
      return origCommand(req)
    })

    const renamePromise = useAppStore.getState().renameWorkspaceEntry(sessionId, scopeA, 'shared.ts', 'shared-renamed.ts')

    // Switch to Worktree B with its OWN `shared.ts` tab & draft while Worktree A's rename is in flight!
    useAppStore.getState().syncIdeWorkspaceScope(scopeB)
    useAppStore.setState({
      ideOpenTabs: ['shared.ts'],
      ideActivePath: 'shared.ts',
      ideContentByPath: { 'shared.ts': 'scope-B-content' },
      ideDraftsByPath: { 'shared.ts': 'draft-in-B' },
      ideShaByPath: { 'shared.ts': 'b'.repeat(64) },
    })

    releaseRename()
    expect(await renamePromise).toBe(true)

    // Worktree B's active `shared.ts` tab & draft MUST be completely untouched!
    let st = useAppStore.getState()
    expect(st.ideActiveScopeId).toBe(scopeB)
    expect(st.ideOpenTabs).toEqual(['shared.ts'])
    expect(st.ideDraftsByPath['shared.ts']).toBe('draft-in-B')
    // Worktree A's bucket WAS updated cleanly!
    expect(st.ideBucketsByScope[scopeA]?.ideOpenTabs).toContain('shared-renamed.ts')
    expect(st.ideBucketsByScope[scopeA]?.ideDraftsByPath['shared-renamed.ts']).toBe('draft-in-A')

    // B5b: unbindWorkspace clears Scope A's bucket so re-binding Scope A starts clean with 0 zombie tabs/drafts
    useAppStore.getState().syncIdeWorkspaceScope(scopeA)
    expect(await useAppStore.getState().unbindWorkspace(scopeA)).toBe(true)
    expect(useAppStore.getState().ideBucketsByScope[scopeA]).toBeUndefined()
    useAppStore.getState().syncIdeWorkspaceScope(scopeA)
    st = useAppStore.getState()
    expect(st.ideOpenTabs.filter((p) => !p.startsWith('attached/'))).toEqual([])
    expect(st.ideDraftsByPath['shared-renamed.ts']).toBeUndefined()

    // B6: Subdirectory drop expands target_rel_dir ancestors and refreshes subdirectory entries
    await demo.command({ op: 'create_workspace_entry', session_id: sessionId, scope_id: scopeA, rel_path: 'src/nested', kind: 'directory' })
    const el = await mountNode(<IdeEditorPane />)
    await act(async () => {
      demo.stageDemoDroppedImportForTest({
        sessionId,
        scopeId: scopeA,
        targetRelDir: 'src/nested',
        files: [{ name: 'dropped-child.ts', contentUtf8: 'export const ok = true\n' }],
      })
    })
    await waitForCondition(
      () =>
        useAppStore.getState().ideExpandedDirs['src'] === true &&
        useAppStore.getState().ideExpandedDirs['src/nested'] === true &&
        (useAppStore.getState().workspaceFilesByKey[`${scopeA}:src/nested`] ?? []).some(
          (e) => e.rel_path === 'src/nested/dropped-child.ts',
        ),
    )
    expect(el).not.toBeNull()
    expect(useAppStore.getState().ideExpandedDirs['src']).toBe(true)
    expect(useAppStore.getState().ideExpandedDirs['src/nested']).toBe(true)
  })

  it('B7: FindBar re-syncs highlights & counts immediately on tab switch and live document edits', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/tab-a.ts', 'needle one\nneedle two\n')
    demo.upsertDemoWorkspaceFileForTest('src/tab-b.ts', 'needle only once\n')
    await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/tab-a.ts')
    await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/tab-b.ts')
    useAppStore.getState().setIdeActivePath('src/tab-a.ts')

    const el = await mountNode(<IdeEditorPane />)
    await waitForCondition(() => el.querySelector('.cm-editor') !== null)
    const isMacEnv = /Mac|iPhone|iPad/.test(navigator.userAgent)
    const view = EditorView.findFromDOM(el.querySelector<HTMLElement>('.cm-editor')!)!

    await act(async () => {
      view.contentDOM.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'f', code: 'KeyF', metaKey: isMacEnv, ctrlKey: !isMacEnv, bubbles: true }),
      )
    })
    await waitForCondition(() => el.querySelector('[data-ide-find-input]') !== null)
    const findInput = el.querySelector<HTMLInputElement>('[data-ide-find-input]')!
    await act(async () => {
      setInputValue(findInput, 'needle')
    })
    await waitForCondition(() => (el.querySelector('[data-ide-find-count]')?.textContent ?? '').includes('/ 2'))
    expect(el.querySelector('[data-ide-find-count]')?.textContent).toContain('/ 2')

    // Switch to tab-b -> count immediately updates from 2 to 1!
    await act(async () => {
      useAppStore.getState().setIdeActivePath('src/tab-b.ts')
    })
    await waitForCondition(() => (el.querySelector('[data-ide-find-count]')?.textContent ?? '').includes('/ 1'))
    expect(el.querySelector('[data-ide-find-count]')?.textContent).toContain('/ 1')

    // Live edit adds a second "needle" -> count immediately updates from 1 to 2!
    const liveView = EditorView.findFromDOM(el.querySelector<HTMLElement>('.cm-editor')!)!
    await act(async () => {
      liveView.contentDOM.blur()
      liveView.dispatch({ changes: { from: liveView.state.doc.length, to: liveView.state.doc.length, insert: 'needle again\n' } })
    })
    await waitForCondition(() => (el.querySelector('[data-ide-find-count]')?.textContent ?? '').includes('/ 2'))
    expect(el.querySelector('[data-ide-find-count]')?.textContent).toContain('/ 2')
  })

  it('R2-B2: Stage-1 auto_committed for inactive Scope A expands Scope A bucket without mutating active Scope B ideExpandedDirs', async () => {
    const { sessionId, scopeId: scopeA } = await bootstrapDemo()
    const scopeB = `git-${'d'.repeat(64)}`
    await demo.command({
      op: 'create_workspace_entry',
      session_id: sessionId,
      scope_id: scopeA,
      rel_path: 'src/deep',
      kind: 'directory',
    })
    const el = await mountNode(<IdeEditorPane />)

    // Switch active IDE scope to Scope B with empty expanded dirs
    await act(async () => {
      useAppStore.getState().syncIdeWorkspaceScope(scopeB)
    })
    expect(useAppStore.getState().ideActiveScopeId).toBe(scopeB)
    expect(useAppStore.getState().ideExpandedDirs).toEqual({})

    // Stage-1 auto_committed arrives asynchronously for Scope A!
    await act(async () => {
      demo.stageDemoDroppedImportForTest({
        sessionId,
        scopeId: scopeA,
        targetRelDir: 'src/deep',
        files: [{ name: 'bg-drop.ts', contentUtf8: 'export const bg = 1\n' }],
      })
    })
    await waitForCondition(
      () => useAppStore.getState().ideBucketsByScope[scopeA]?.ideExpandedDirs['src/deep'] === true,
    )

    const st = useAppStore.getState()
    expect(el).not.toBeNull()
    expect(st.ideActiveScopeId).toBe(scopeB)
    expect(st.ideExpandedDirs).toEqual({})
    expect(st.ideBucketsByScope[scopeA]?.ideExpandedDirs['src']).toBe(true)
    expect(st.ideBucketsByScope[scopeA]?.ideExpandedDirs['src/deep']).toBe(true)
  })

  it('R2-B3: Escape during inline tree create/rename while Diff mode is open cancels inlineEdit and keeps Diff mode open', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/diff-inline.ts', 'export const x = 1\n')
    await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/diff-inline.ts')
    const el = await mountNode(<IdeEditorPane />)
    await waitForCondition(() => el.querySelector('.cm-editor') !== null)

    // Enter Diff mode
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-toggle-diff-btn]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-slot="ide-diff-surface"]') !== null)
    expect(useAppStore.getState().ideDiffMode).toBe(true)

    // Open inline new-file input in the tree while Diff mode is active
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-tree-new-file]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-ide-inline-input]') !== null)
    const inlineInput = el.querySelector<HTMLInputElement>('[data-ide-inline-input]')!

    // Press Escape on inline input -> cancels inlineEdit WITHOUT exiting Diff mode!
    await act(async () => {
      inlineInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    await waitForCondition(() => el.querySelector('[data-ide-inline-input]') === null)
    expect(el.querySelector('[data-ide-inline-input]')).toBeNull()
    expect(useAppStore.getState().ideDiffMode).toBe(true)
    expect(el.querySelector('[data-slot="ide-diff-surface"]')).not.toBeNull()
  })
})
