// Dynamic-import registry for the 7 native CM6 Lezer language families + comment tokens for 30+ Shiki languages.
// Every one of the 7 `@codemirror/lang-*` packages is directly imported via dynamic `import()` (D52 R01 compliant).
import type { Extension } from '@codemirror/state'
import { EditorState } from '@codemirror/state'

export type IdeLanguageResolution =
  | { kind: 'lezer'; family: string; load: () => Promise<Extension> }
  | { kind: 'shiki'; langId: string }
  | { kind: 'plain' }

const LEZER_CACHE = new Map<string, Promise<Extension>>()

function cachedLoad(key: string, loader: () => Promise<Extension>): Promise<Extension> {
  const existing = LEZER_CACHE.get(key)
  if (existing) return existing
  const pending = loader().catch(() => {
    LEZER_CACHE.delete(key)
    return []
  })
  LEZER_CACHE.set(key, pending)
  return pending
}

export function resolveCm6Language(langId: string): IdeLanguageResolution {
  switch (langId) {
    case 'js':
      return {
        kind: 'lezer',
        family: 'js',
        load: () =>
          cachedLoad('js', async () => {
            const { javascript } = await import('@codemirror/lang-javascript')
            return javascript({ jsx: false, typescript: false })
          }),
      }
    case 'jsx':
      return {
        kind: 'lezer',
        family: 'jsx',
        load: () =>
          cachedLoad('jsx', async () => {
            const { javascript } = await import('@codemirror/lang-javascript')
            return javascript({ jsx: true, typescript: false })
          }),
      }
    case 'ts':
      return {
        kind: 'lezer',
        family: 'ts',
        load: () =>
          cachedLoad('ts', async () => {
            const { javascript } = await import('@codemirror/lang-javascript')
            return javascript({ jsx: false, typescript: true })
          }),
      }
    case 'tsx':
      return {
        kind: 'lezer',
        family: 'tsx',
        load: () =>
          cachedLoad('tsx', async () => {
            const { javascript } = await import('@codemirror/lang-javascript')
            return javascript({ jsx: true, typescript: true })
          }),
      }
    case 'rust':
      return {
        kind: 'lezer',
        family: 'rust',
        load: () =>
          cachedLoad('rust', async () => {
            const { rust } = await import('@codemirror/lang-rust')
            return rust()
          }),
      }
    case 'python':
      return {
        kind: 'lezer',
        family: 'python',
        load: () =>
          cachedLoad('python', async () => {
            const { python } = await import('@codemirror/lang-python')
            return python()
          }),
      }
    case 'json':
      return {
        kind: 'lezer',
        family: 'json',
        load: () =>
          cachedLoad('json', async () => {
            const { json } = await import('@codemirror/lang-json')
            return json()
          }),
      }
    case 'markdown':
      return {
        kind: 'lezer',
        family: 'markdown',
        load: () =>
          cachedLoad('markdown', async () => {
            const { markdown } = await import('@codemirror/lang-markdown')
            return markdown()
          }),
      }
    case 'css':
      return {
        kind: 'lezer',
        family: 'css',
        load: () =>
          cachedLoad('css', async () => {
            const { css } = await import('@codemirror/lang-css')
            return css()
          }),
      }
    case 'html':
      return {
        kind: 'lezer',
        family: 'html',
        load: () =>
          cachedLoad('html', async () => {
            const { html } = await import('@codemirror/lang-html')
            return html()
          }),
      }
    case 'text':
      return { kind: 'plain' }
    default:
      return { kind: 'shiki', langId }
  }
}

/** LanguageData `commentTokens` extension for non-Lezer languages so `⌘/` (`toggleComment`) works across all 40 languages. */
export function commentTokensExtensionForLang(langId: string): Extension {
  switch (langId) {
    case 'swift':
    case 'go':
    case 'kotlin':
    case 'dart':
    case 'java':
    case 'c':
    case 'cpp':
    case 'csharp':
    case 'objective-c':
    case 'php':
    case 'zig':
    case 'proto':
    case 'jsonc':
    case 'scss':
    case 'less':
      return EditorState.languageData.of(() => [{ commentTokens: { line: '//', block: { open: '/*', close: '*/' } } }])
    case 'bash':
    case 'yaml':
    case 'toml':
    case 'ruby':
    case 'docker':
    case 'makefile':
    case 'dotenv':
    case 'graphql':
    case 'ini':
      return EditorState.languageData.of(() => [{ commentTokens: { line: '#' } }])
    case 'sql':
    case 'lua':
      return EditorState.languageData.of(() => [{ commentTokens: { line: '--' } }])
    case 'xml':
    case 'vue':
    case 'svelte':
      return EditorState.languageData.of(() => [{ commentTokens: { block: { open: '<!--', close: '-->' } } }])
    default:
      return []
  }
}
