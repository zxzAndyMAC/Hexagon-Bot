// D58-UI-IDE-EDITOR Regression Test Suite:
// 1. CSS structural lock: `input, textarea` inside `@layer base`, metric-locked overlay/textarea,
//    transparent active textarea + WKWebView ::selection fill, `.hx-tk-k` font-weight: 400.
// 2. Markdown Preview | Source dual mode: default preview, GFM table/heading/list rendering,
//    live dirty-draft preview, Cmd+S save in preview, ArrowLeft/ArrowRight roving tab keyboard nav.
// 3. All-extension & special-filename pure-JS dynamic Shiki syntax highlighting (.swift, .go, .kt,
//    Dockerfile, Makefile) + recognized language badge + scroll sync.
// 4. 7-locale i18n parity for ide.modePreview & ide.modeSource with zero CJK leakage in non-CJK locales.
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { EditorView } from '@codemirror/view'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import zhCNLocale from '@/i18n/locales/zh-CN.json'
import zhTWLocale from '@/i18n/locales/zh-TW.json'
import jaLocale from '@/i18n/locales/ja.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import ptLocale from '@/i18n/locales/pt.json'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport'
import { inferIdeLanguageInfo, isMarkdownPath } from '@/lib/codeHighlight'
import { TooltipProvider } from '@/components/ui/tooltip'
import IdeEditorPane from '@/components/views/IdeEditorPane'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

function findCm6View(el: HTMLElement): EditorView | null {
  const cm = el.querySelector<HTMLElement>('.cm-editor')
  return cm ? EditorView.findFromDOM(cm) : null
}

async function waitForCondition(check: () => boolean, maxAttempts = 40): Promise<void> {
  for (let i = 0; i < maxAttempts; i += 1) {
    if (check()) return
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 15))
    })
  }
}

async function mountPane(): Promise<HTMLDivElement> {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(
      <TooltipProvider>
        <IdeEditorPane />
      </TooltipProvider>,
    )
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

beforeEach(async () => {
  await i18n.changeLanguage('en')
})

afterEach(async () => {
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

async function readUiSrc(relPath: string): Promise<string> {
  const modName = ['node', 'fs'].join(':')
  const fsMod = (await import(/* @vite-ignore */ modName)) as {
    readFileSync: (p: string, enc: string) => string
  }
  return fsMod.readFileSync(`src/${relPath}`, 'utf8')
}

describe('D58-UI-IDE-EDITOR: CSS metric lock & cascade hygiene', () => {
  it('places input, textarea reset inside @layer base and locks identical monospace overlay/textarea metrics', async () => {
    const css = await readUiSrc('index.css')

    // 1. `input, textarea` must be wrapped inside `@layer base` (never unlayered)
    const layeredInputMatch = css.match(/@layer\s+base\s*\{[^}]*input,\s*textarea\s*\{[^}]*font:\s*inherit;[^}]*color:\s*var\(--ink\);[^}]*\}[^}]*\}/s)
    expect(layeredInputMatch).not.toBeNull()
    const withoutLayeredBlock = css.replace(/@layer\s+base\s*\{[\s\S]*?\n\}/g, '')
    expect(withoutLayeredBlock).not.toMatch(/^\s*input,\s*textarea\s*\{/m)

    // 2. Shared IDE surface lock guarantees identical monospace layout metrics for <pre> and <textarea>
    const surfaceRule = css.match(/\.hx-ide-surface-text,\s*\[data-slot="ide-shiki-overlay"\],\s*\.hx-ide-textarea\s*\{([\s\S]*?)\}/)
    expect(surfaceRule).not.toBeNull()
    const body = surfaceRule![1]
    expect(body).toContain('font-family: var(--mono);')
    expect(body).toContain('font-size: 12.5px;')
    expect(body).toContain('font-weight: 400;')
    expect(body).toContain('line-height: 20px;')
    expect(body).toContain('tab-size: 2;')
    expect(body).toContain('letter-spacing: 0;')
    expect(body).toContain('font-variant-ligatures: none;')
    expect(body).toContain('padding: 12px;')
    expect(body).toContain('white-space: pre;')
    expect(body).toContain('overflow-wrap: normal;')
    expect(body).toContain('box-sizing: border-box;')

    // 3. Overlay tokens lock font-weight and font-style to prevent horizontal drift on CJK/wide chars
    expect(css).toMatch(/\[data-slot="ide-shiki-overlay"\]\s+\.hx-tk-k\s*\{[^}]*font-weight:\s*400;/)
    expect(css).toMatch(/\[data-slot="ide-shiki-overlay"\]\s+\.hx-tk-c\s*\{[^}]*font-style:\s*normal;/)

    // 4. Active overlay textarea forces transparent text + WKWebView transparent selection fill
    const activeTextarea = css.match(/\.hx-ide-textarea\[data-ide-overlay-active="true"\]\s*\{([\s\S]*?)\}/)
    expect(activeTextarea).not.toBeNull()
    expect(activeTextarea![1]).toContain('color: transparent;')
    expect(activeTextarea![1]).toContain('-webkit-text-fill-color: transparent;')
    expect(activeTextarea![1]).toContain('caret-color: var(--ink);')

    const activeSelection = css.match(/\.hx-ide-textarea\[data-ide-overlay-active="true"\]::selection\s*\{([\s\S]*?)\}/)
    expect(activeSelection).not.toBeNull()
    expect(activeSelection![1]).toContain('-webkit-text-fill-color: transparent;')

    // 5. Scoped IDE preview padding/width and overlay scroll runway
    const previewDocRule = css.match(/\[data-slot="ide-markdown-preview"\]\s+\.msg-body\.md-doc\s*\{([\s\S]*?)\}/)
    expect(previewDocRule).not.toBeNull()
    expect(previewDocRule![1]).toContain('padding: 20px 28px;')

    const previewChildRule = css.match(/\[data-slot="ide-markdown-preview"\]\s+\.msg-body\.md-doc\s*>\s*\*\s*\{([\s\S]*?)\}/)
    expect(previewChildRule).not.toBeNull()
    expect(previewChildRule![1]).toContain('max-width: 100%;')

    const overlayRunwayRule = css.match(/\n\[data-slot="ide-shiki-overlay"\]\s*\{([\s\S]*?)\}/)
    expect(overlayRunwayRule).not.toBeNull()
    expect(overlayRunwayRule![1]).toContain('padding-right: 36px;')
    expect(overlayRunwayRule![1]).toContain('padding-bottom: 36px;')
  })

  it('uses zero dangerouslySetInnerHTML and zero native <select> in IDE editor modules', async () => {
    for (const rel of [
      'components/views/IdeEditorPane.tsx',
      'components/views/IdeCodeSurface.tsx',
      'lib/codeHighlight.ts',
    ]) {
      const src = await readUiSrc(rel)
      expect(src).not.toMatch(/dangerouslySetInnerHTML\s*[=:]/)
      expect(src).not.toMatch(/<select[\s>]/)
    }
  })
})

describe('D58-UI-IDE-EDITOR: Markdown Preview | Source dual mode', () => {
  it('defaults .md to Preview, supports Source editing with live dirty-draft preview, keyboard tab switching, and Cmd+S save', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    const mdPath = 'docs/AGENTS.md'
    const initialMd = [
      '# Hexagon Agents Guide',
      '',
      '- Rule alpha',
      '- Rule beta',
      '',
      '| Gate | Status |',
      '| --- | --- |',
      '| Tokens | PASS |',
      '',
      '```ts',
      'export const ok = true',
      '```',
      '',
    ].join('\n')

    demo.upsertDemoWorkspaceFileForTest(mdPath, initialMd)
    await useAppStore.getState().openWorkspaceFileChunked(sessionId, scopeId, mdPath)

    const el = await mountPane()

    // Defaults to Preview mode
    const previewTab = el.querySelector<HTMLButtonElement>('[data-ide-mode-tab="preview"]')!
    const sourceTab = el.querySelector<HTMLButtonElement>('[data-ide-mode-tab="source"]')!
    expect(previewTab).not.toBeNull()
    expect(sourceTab).not.toBeNull()
    expect(previewTab.getAttribute('aria-selected')).toBe('true')
    expect(sourceTab.getAttribute('aria-selected')).toBe('false')
    expect(el.querySelector('[data-ide-lang-badge="markdown"]')?.textContent).toBe('Markdown')

    const previewPane = el.querySelector('[data-slot="ide-markdown-preview"]')!
    expect(previewPane).not.toBeNull()
    expect(previewPane.querySelector('h1')?.textContent).toBe('Hexagon Agents Guide')
    expect(previewPane.querySelectorAll('li').length).toBe(2)
    expect(previewPane.querySelector('table')).not.toBeNull()
    expect(previewPane.querySelector('th')?.textContent).toBe('Gate')
    expect(previewPane.querySelector('[data-slot="code-block"] .hx-tk-k')).not.toBeNull()
    expect(el.querySelector('.cm-editor')).toBeNull()

    // Click Source -> mounts IdeCodeSurface with editable CodeMirror 6 EditorView
    await act(async () => {
      sourceTab.click()
    })
    expect(sourceTab.getAttribute('aria-selected')).toBe('true')
    expect(previewTab.getAttribute('aria-selected')).toBe('false')
    expect(el.querySelector('[data-slot="ide-markdown-preview"]')).toBeNull()

    await waitForCondition(() => findCm6View(el) !== null)
    const view = findCm6View(el)!
    expect(view.state.doc.toString()).toBe(initialMd)

    // Edit dirty draft in Source
    const editedMd = '# Updated Draft Heading\n\nLive unsaved paragraph.\n'
    await act(async () => {
      view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: editedMd } })
    })
    expect(useAppStore.getState().ideDraftsByPath[mdPath]).toBe(editedMd)

    // Switch back to Preview -> renders live dirty draft immediately
    await act(async () => {
      previewTab.click()
    })
    const updatedPreview = el.querySelector('[data-slot="ide-markdown-preview"]')!
    expect(updatedPreview).not.toBeNull()
    expect(updatedPreview.querySelector('h1')?.textContent).toBe('Updated Draft Heading')
    expect(updatedPreview.textContent).toContain('Live unsaved paragraph.')

    // Keyboard ArrowRight switches Preview -> Source, ArrowLeft switches Source -> Preview
    await act(async () => {
      previewTab.focus()
      previewTab.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }))
    })
    expect(sourceTab.getAttribute('aria-selected')).toBe('true')
    await waitForCondition(() => el.querySelector('.cm-editor') !== null)
    expect(el.querySelector('.cm-editor')).not.toBeNull()

    await act(async () => {
      sourceTab.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true }))
    })
    expect(previewTab.getAttribute('aria-selected')).toBe('true')
    expect(el.querySelector('[data-slot="ide-markdown-preview"]')).not.toBeNull()

    // Cmd+S saves dirty draft even while in Preview mode
    await act(async () => {
      el.querySelector('[data-slot="ide-markdown-preview"]')!.dispatchEvent(
        new KeyboardEvent('keydown', { key: 's', metaKey: true, bubbles: true }),
      )
    })
    await waitForCondition(() => useAppStore.getState().ideContentByPath[mdPath] === editedMd)
    expect(useAppStore.getState().ideContentByPath[mdPath]).toBe(editedMd)
  })

  it('auto-switches an open .md file from Preview to Source on a new ideJumpTarget nonce and preserves manual switch back to Preview', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    const mdPath = 'docs/JUMP_GUIDE.md'
    const mdText = '# Title\n\nTarget line 3\nLine 4\n'

    demo.upsertDemoWorkspaceFileForTest(mdPath, mdText)
    await useAppStore.getState().openWorkspaceFileChunked(sessionId, scopeId, mdPath)

    const el = await mountPane()
    const previewTab = () => el.querySelector<HTMLButtonElement>('[data-ide-mode-tab="preview"]')!
    const sourceTab = () => el.querySelector<HTMLButtonElement>('[data-ide-mode-tab="source"]')!

    // Starts in Preview mode
    expect(previewTab().getAttribute('aria-selected')).toBe('true')
    expect(el.querySelector('[data-slot="ide-markdown-preview"]')).not.toBeNull()
    expect(el.querySelector('[data-slot="ide-code-surface"]')).toBeNull()

    // Firing a new ideJumpTarget switches to Source mode and highlights line 3
    await act(async () => {
      useAppStore.setState({ ideJumpTarget: { path: mdPath, line: 3, nonce: 5001 } })
    })
    expect(sourceTab().getAttribute('aria-selected')).toBe('true')
    expect(previewTab().getAttribute('aria-selected')).toBe('false')
    await waitForCondition(
      () => el.querySelector('[data-ide-gutter-line="3"]')?.getAttribute('data-ide-line-highlighted') === 'true',
    )
    expect(el.querySelector('[data-slot="ide-code-surface"]')).not.toBeNull()
    expect(el.querySelector('[data-ide-gutter-line="3"]')?.getAttribute('data-ide-line-highlighted')).toBe('true')

    // Clicking back to Preview must remain in Preview without reverting to Source for the same nonce
    await act(async () => {
      previewTab().click()
    })
    expect(previewTab().getAttribute('aria-selected')).toBe('true')
    expect(el.querySelector('[data-slot="ide-markdown-preview"]')).not.toBeNull()
    expect(el.querySelector('[data-slot="ide-code-surface"]')).toBeNull()
  })
})

describe('D58-UI-IDE-EDITOR: All-extension & special-filename pure-JS dynamic Shiki highlighting', () => {
  it('recognizes all required extensions and special filenames case-insensitively', () => {
    expect(isMarkdownPath('AGENTS.md')).toBe(true)
    expect(isMarkdownPath('docs/Guide.MDX')).toBe(true)
    expect(isMarkdownPath('Sources/App.swift')).toBe(false)

    expect(inferIdeLanguageInfo('Sources/AndorAssetBookmarkControls.swift')).toEqual({ id: 'swift', label: 'Swift' })
    expect(inferIdeLanguageInfo('Package.swift')).toEqual({ id: 'swift', label: 'Swift' })
    expect(inferIdeLanguageInfo('ios/Bridge.mm')).toEqual({ id: 'objective-c', label: 'Objective-C' })
    expect(inferIdeLanguageInfo('android/Main.kt')).toEqual({ id: 'kotlin', label: 'Kotlin' })
    expect(inferIdeLanguageInfo('lib/main.dart')).toEqual({ id: 'dart', label: 'Dart' })
    expect(inferIdeLanguageInfo('cmd/server/main.go')).toEqual({ id: 'go', label: 'Go' })
    expect(inferIdeLanguageInfo('deploy/Dockerfile.prod')).toEqual({ id: 'docker', label: 'Dockerfile' })
    expect(inferIdeLanguageInfo('Dockerfile')).toEqual({ id: 'docker', label: 'Dockerfile' })
    expect(inferIdeLanguageInfo('Makefile')).toEqual({ id: 'makefile', label: 'Makefile' })
    expect(inferIdeLanguageInfo('GNUmakefile')).toEqual({ id: 'makefile', label: 'Makefile' })
    expect(inferIdeLanguageInfo('ios/Podfile')).toEqual({ id: 'ruby', label: 'Ruby' })
    expect(inferIdeLanguageInfo('Gemfile')).toEqual({ id: 'ruby', label: 'Ruby' })
    expect(inferIdeLanguageInfo('.env.local')).toEqual({ id: 'dotenv', label: 'Dotenv' })
    expect(inferIdeLanguageInfo('.gitignore')).toEqual({ id: 'ini', label: 'INI' })
    expect(inferIdeLanguageInfo('Config/Release.xcconfig')).toEqual({ id: 'ini', label: 'INI' })
    expect(inferIdeLanguageInfo('schema/user.proto')).toEqual({ id: 'proto', label: 'Protobuf' })
    expect(inferIdeLanguageInfo('api/query.graphql')).toEqual({ id: 'graphql', label: 'GraphQL' })
    expect(inferIdeLanguageInfo('src/App.vue')).toEqual({ id: 'vue', label: 'Vue' })
    expect(inferIdeLanguageInfo('src/App.svelte')).toEqual({ id: 'svelte', label: 'Svelte' })
    expect(inferIdeLanguageInfo('notes.unknownext')).toEqual({ id: 'text', label: 'Plain Text' })
  })

  it('dynamically highlights .swift, .go, .kt, Dockerfile, and Makefile with distinct .hx-tk-* classes and synced scroll', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()

    const cases: Array<{
      relPath: string
      expectedId: string
      expectedLabel: string
      content: string
      requiredClasses: string[]
    }> = [
      {
        relPath: 'Sources/AndorAssetBookmarkControls.swift',
        expectedId: 'swift',
        expectedLabel: 'Swift',
        content: [
          '// Bookmark controls',
          'import SwiftUI',
          'struct BookmarkControls: View {',
          '  @State private var count = 42',
          '  static func label() -> String {',
          '    return "Bookmark"',
          '  }',
          '}',
          '',
        ].join('\n'),
        requiredClasses: ['.hx-tk-k', '.hx-tk-s', '.hx-tk-f', '.hx-tk-n', '.hx-tk-t', '.hx-tk-c'],
      },
      {
        relPath: 'cmd/app/main.go',
        expectedId: 'go',
        expectedLabel: 'Go',
        content: '// Entry\npackage main\nfunc main() {\n  const n = 10\n  msg := "ready"\n}\n',
        requiredClasses: ['.hx-tk-k', '.hx-tk-s', '.hx-tk-f', '.hx-tk-n', '.hx-tk-c'],
      },
      {
        relPath: 'app/src/Main.kt',
        expectedId: 'kotlin',
        expectedLabel: 'Kotlin',
        content: '// Screen\n@Composable\nfun MainScreen(title: String) {\n  val total = 9\n  println("ok")\n}\n',
        requiredClasses: ['.hx-tk-k', '.hx-tk-s', '.hx-tk-f', '.hx-tk-n', '.hx-tk-t', '.hx-tk-c'],
      },
      {
        relPath: 'deploy/Dockerfile',
        expectedId: 'docker',
        expectedLabel: 'Dockerfile',
        content: '# Production image\nFROM node:22-alpine AS builder\nENV NODE_ENV=production\nRUN npm ci\n',
        requiredClasses: ['.hx-tk-k', '.hx-tk-c'],
      },
      {
        relPath: 'Makefile',
        expectedId: 'makefile',
        expectedLabel: 'Makefile',
        content: '# Build\nall: build\n\t$(CC) -O2 main.c\n',
        requiredClasses: ['.hx-tk-c', '.hx-tk-f'],
      },
    ]

    for (const c of cases) {
      demo.upsertDemoWorkspaceFileForTest(c.relPath, c.content)
    }

    await useAppStore.getState().openWorkspaceFileChunked(sessionId, scopeId, cases[0].relPath)
    const el = await mountPane()

    for (const c of cases) {
      await act(async () => {
        await useAppStore.getState().openWorkspaceFileChunked(sessionId, scopeId, c.relPath)
      })

      const badge = el.querySelector(`[data-ide-lang-badge="${c.expectedId}"]`)
      expect(badge?.textContent, `badge for ${c.relPath}`).toBe(c.expectedLabel)
      expect(el.querySelector('[data-slot="ide-markdown-mode-tabs"]')).toBeNull()

      await waitForCondition(() => {
        const cmContent = el.querySelector('.cm-content')
        return Boolean(cmContent && c.requiredClasses.every((cls) => cmContent.querySelector(cls) !== null))
      })

      const cmContent = el.querySelector<HTMLElement>('.cm-content')!
      const cmScroller = el.querySelector<HTMLElement>('.cm-scroller')!
      expect(cmContent, `cm-content for ${c.relPath}`).not.toBeNull()
      expect(cmScroller, `cm-scroller for ${c.relPath}`).not.toBeNull()

      for (const cls of c.requiredClasses) {
        expect(cmContent.querySelector(cls), `${c.relPath} should emit ${cls}`).not.toBeNull()
      }

      // Verify CM6 unified scroller accepts scrollTop & scrollLeft updates cleanly
      await act(async () => {
        cmScroller.scrollTop = 48
        cmScroller.scrollLeft = 24
        cmScroller.dispatchEvent(new Event('scroll'))
      })
      expect(cmScroller.scrollTop).toBe(48)
      expect(cmScroller.scrollLeft).toBe(24)
    }
  })
})

describe('D58-UI-IDE-EDITOR: 7-locale i18n parity & zero CJK leakage', () => {
  it('defines ide.modePreview and ide.modeSource in all 7 locales with zero CJK in non-CJK locales', () => {
    const locales: Array<[string, { ide?: Record<string, string> }]> = [
      ['en', enLocale],
      ['zh-CN', zhCNLocale],
      ['zh-TW', zhTWLocale],
      ['ja', jaLocale],
      ['es', esLocale],
      ['fr', frLocale],
      ['pt', ptLocale],
    ]
    const nonCjkLocales = new Set(['en', 'es', 'fr', 'pt'])
    const cjkRegex = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

    const findCjkStrings = (node: unknown, prefix = ''): string[] => {
      if (typeof node === 'string') {
        return cjkRegex.test(node) ? [`${prefix}: ${node}`] : []
      }
      if (Array.isArray(node)) {
        return node.flatMap((item, idx) => findCjkStrings(item, `${prefix}[${idx}]`))
      }
      if (node && typeof node === 'object') {
        return Object.entries(node as Record<string, unknown>).flatMap(([k, v]) =>
          findCjkStrings(v, prefix ? `${prefix}.${k}` : k),
        )
      }
      return []
    }

    for (const [loc, data] of locales) {
      expect(typeof data.ide?.modePreview, `${loc} ide.modePreview`).toBe('string')
      expect(data.ide!.modePreview.trim().length, `${loc} ide.modePreview non-empty`).toBeGreaterThan(0)
      expect(typeof data.ide?.modeSource, `${loc} ide.modeSource`).toBe('string')
      expect(data.ide!.modeSource.trim().length, `${loc} ide.modeSource non-empty`).toBeGreaterThan(0)

      if (nonCjkLocales.has(loc)) {
        expect(findCjkStrings(data), `${loc} must have zero CJK characters`).toEqual([])
      }
    }
  })
})
