// CodeMirror 6 Theme & HighlightStyle mapped 100% to existing Hexagon OKLCH variables & .hx-tk-* classes.
// ZERO new CSS tokens (142 OKLCH tokens conserved), ZERO inline hex colors, WCAG AA light + dark.
import { HighlightStyle, syntaxHighlighting } from '@codemirror/language'
import { EditorView } from '@codemirror/view'
import { tags as t } from '@lezer/highlight'

export const hexagonHighlightStyle = HighlightStyle.define([
  { tag: [t.keyword, t.controlKeyword, t.operatorKeyword, t.definitionKeyword, t.moduleKeyword, t.modifier], class: 'hx-tk-k' },
  { tag: [t.string, t.special(t.string), t.regexp, t.inserted], class: 'hx-tk-s' },
  { tag: [t.number, t.integer, t.float, t.bool, t.null, t.atom, t.self, t.heading, t.monospace], class: 'hx-tk-n' },
  { tag: [t.comment, t.lineComment, t.blockComment, t.docComment], class: 'hx-tk-c' },
  {
    tag: [
      t.function(t.variableName),
      t.function(t.propertyName),
      t.definition(t.variableName),
      t.typeName,
      t.className,
      t.namespace,
      t.propertyName,
      t.labelName,
    ],
    class: 'hx-tk-f',
  },
  { tag: [t.tagName, t.attributeName, t.meta, t.annotation, t.deleted], class: 'hx-tk-t' },
])

export const hexagonSyntaxHighlighting = syntaxHighlighting(hexagonHighlightStyle)

export const hexagonEditorTheme = EditorView.theme({
  '&': {
    height: '100%',
    flex: '1 1 0%',
    minHeight: '0',
    backgroundColor: 'var(--surface)',
    color: 'var(--ink)',
    fontFamily: 'var(--mono)',
    fontSize: '12.5px',
    lineHeight: '20px',
  },
  '&.cm-focused': {
    outline: 'none',
  },
  '.cm-scroller': {
    flex: '1 1 0%',
    minHeight: '0',
    fontFamily: 'var(--mono)',
    fontSize: '12.5px',
    lineHeight: '20px',
    overflow: 'auto',
  },
  '.cm-content': {
    caretColor: 'var(--ink)',
    padding: '12px 16px 36px 8px',
    fontVariantLigatures: 'none',
  },
  '.cm-line': {
    padding: '0 4px',
  },
  '.cm-cursor, .cm-dropCursor': {
    borderLeftColor: 'var(--ink)',
  },
  '&.cm-focused .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection': {
    backgroundColor: 'var(--accent-tint)',
  },
  '.cm-activeLine': {
    backgroundColor: 'transparent',
  },
  '.cm-gutters': {
    backgroundColor: 'var(--inset)',
    color: 'var(--ink-3)',
    borderRight: '1px solid var(--line-soft)',
    fontFamily: 'var(--mono)',
    fontSize: '11px',
    userSelect: 'none',
  },
  '.cm-lineNumbers .cm-gutterElement': {
    padding: '0 8px 0 12px',
    minWidth: '40px',
    fontVariantNumeric: 'tabular-nums',
  },
  '.cm-foldGutter .cm-gutterElement': {
    padding: '0 4px 0 2px',
    color: 'var(--ink-3)',
  },
  '.cm-activeLineGutter': {
    backgroundColor: 'var(--hover)',
    color: 'var(--ink)',
  },
  '.cm-matchingBracket, .cm-nonmatchingBracket': {
    backgroundColor: 'transparent',
    outline: '1px solid var(--line-strong)',
    borderRadius: '2px',
  },
  '.cm-searchMatch': {
    backgroundColor: 'var(--hover-2)',
    borderRadius: '2px',
  },
  '.cm-searchMatch-selected': {
    backgroundColor: 'var(--accent-tint)',
    outline: '1px solid var(--accent)',
    borderRadius: '2px',
  },
  '.hx-cm-jump-line': {
    backgroundColor: 'var(--hover)',
  },
  '.hx-cm-jump-gutter': {
    backgroundColor: 'var(--hover-2)',
    color: 'var(--ink)',
    fontWeight: '600',
  },
  '.cm-mergeView, .cm-mergeViewEditors': {
    height: '100%',
    backgroundColor: 'var(--surface)',
  },
  '.cm-changedLine': {
    backgroundColor: 'var(--hover)',
  },
  '.cm-deletedChunk': {
    backgroundColor: 'var(--inset)',
    borderLeft: '2px solid var(--red-ink)',
  },
  '.cm-insertedLine, .cm-changedText': {
    backgroundColor: 'var(--accent-tint)',
  },
})
