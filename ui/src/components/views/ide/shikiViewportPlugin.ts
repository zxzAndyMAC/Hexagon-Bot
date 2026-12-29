// Visible-viewport pure-JS Shiki CM6 ViewPlugin (0 .wasm, 0 extra npm).
// Preserves Demo v3.7.1 40-language highlighting for the 30+ non-Lezer languages (.swift/.go/.kt/.toml/etc.)
// with an isolated 32-slot viewport cache cleared immediately on destroy/unmount (D16.3).
import { RangeSetBuilder, StateEffect, type Extension } from '@codemirror/state'
import { Decoration, type DecorationSet, EditorView, ViewPlugin, type ViewUpdate } from '@codemirror/view'
import {
  ensureCodeLanguageLoaded,
  isCodeLanguageLoaded,
  tokenizeCode,
  type HighlightedSpan,
} from '@/lib/codeHighlight'

export const SHIKI_VIEWPORT_CACHE_CAP = 32 as const

const shikiReadyEffect = StateEffect.define<number>()

function hashViewportBlock(langId: string, block: string): string {
  let h = 0x811c9dc5
  for (let i = 0; i < block.length; i += 1) {
    h = Math.imul(h ^ block.charCodeAt(i), 0x01000193) >>> 0
  }
  return `${langId}:${block.length}:${h.toString(36)}`
}

export function createBoundedViewportTokenCache(cap = SHIKI_VIEWPORT_CACHE_CAP) {
  const map = new Map<string, HighlightedSpan[][]>()
  return {
    getOrTokenize(block: string, langId: string): HighlightedSpan[][] | null {
      const key = hashViewportBlock(langId, block)
      const hit = map.get(key)
      if (hit) {
        map.delete(key)
        map.set(key, hit)
        return hit
      }
      const tokenized = tokenizeCode(block, langId, { skipCache: true })
      if (!tokenized) return null
      if (map.size >= cap) {
        const oldest = map.keys().next().value
        if (oldest !== undefined) map.delete(oldest)
      }
      map.set(key, tokenized)
      return tokenized
    },
    size: () => map.size,
    clear: () => map.clear(),
  }
}

function buildVisibleDecorations(
  view: EditorView,
  langId: string,
  cache: ReturnType<typeof createBoundedViewportTokenCache>,
): DecorationSet {
  const builder = new RangeSetBuilder<Decoration>()
  const doc = view.state.doc
  const ranges = view.visibleRanges.length > 0 ? view.visibleRanges : [{ from: 0, to: Math.min(doc.length, 32_768) }]
  const seenLines = new Set<number>()
  for (const { from, to } of ranges) {
    const startLine = doc.lineAt(from).number
    const endLine = doc.lineAt(to).number
    const linesToTokenize: { from: number; text: string }[] = []
    for (let ln = startLine; ln <= endLine; ln += 1) {
      if (seenLines.has(ln)) continue
      seenLines.add(ln)
      const line = doc.line(ln)
      linesToTokenize.push({ from: line.from, text: line.text })
    }
    if (linesToTokenize.length === 0) continue
    const tokenized = cache.getOrTokenize(linesToTokenize.map((l) => l.text).join('\n'), langId)
    if (!tokenized) continue
    for (let i = 0; i < linesToTokenize.length && i < tokenized.length; i += 1) {
      let offset = linesToTokenize[i].from
      for (const span of tokenized[i]) {
        const spanEnd = offset + span.text.length
        if (span.className && spanEnd > offset && spanEnd <= doc.length) {
          builder.add(offset, spanEnd, Decoration.mark({ class: span.className }))
        }
        offset = spanEnd
      }
    }
  }
  return builder.finish()
}

export function createShikiViewportPlugin(langId: string, enabled: boolean): Extension {
  if (!enabled || !langId || langId === 'text') return []
  return ViewPlugin.fromClass(
    class {
      decorations: DecorationSet = Decoration.none
      private generation = 0
      private destroyed = false
      private viewportCache = createBoundedViewportTokenCache(SHIKI_VIEWPORT_CACHE_CAP)

      constructor(view: EditorView) {
        this.refresh(view)
      }

      update(update: ViewUpdate) {
        const ready = update.transactions.some((tr) => tr.effects.some((e) => e.is(shikiReadyEffect)))
        if (update.docChanged || update.viewportChanged || ready) {
          this.refresh(update.view)
        }
      }

      private refresh(view: EditorView) {
        if (this.destroyed) return
        if (isCodeLanguageLoaded(langId)) {
          this.decorations = buildVisibleDecorations(view, langId, this.viewportCache)
          return
        }
        const targetDoc = view.state.doc
        const gen = ++this.generation
        void ensureCodeLanguageLoaded(langId).then((loaded) => {
          if (
            this.destroyed ||
            !loaded ||
            gen !== this.generation ||
            !view.dom.isConnected ||
            view.state.doc !== targetDoc
          ) {
            return
          }
          view.dispatch({ effects: shikiReadyEffect.of(gen) })
        })
      }

      destroy() {
        this.destroyed = true
        this.generation += 1
        this.viewportCache.clear()
      }
    },
    { decorations: (v) => v.decorations },
  )
}
