// Lazy-loaded CodeMirror 6 EditorView surface (V38-UI-IDE-CM6).
// - Zero main-bundle leak: dynamically imported via React.lazy inside IdeCodeSurface.tsx.
// - Per-file/scope native CM6 undo stack preservation (never clobbers history on normal typing).
// - 7 dynamic Lezer families + <= 100L visible-viewport pure-JS Shiki ViewPlugin for 30+ languages.
// - INV-V38-IDE-01: O(N) large-file (>512 KiB) & long-line (>16 KiB) pure-text + word-wrap-off guard.
// - Ready @codemirror/lint Compartment slot for S2-4B WorkspaceDiagnostics integration.
import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from 'react'
import { useTranslation } from 'react-i18next'
import { Compartment, EditorState, RangeSetBuilder, StateEffect, StateField } from '@codemirror/state'
import {
  Decoration,
  type DecorationSet,
  EditorView,
  drawSelection,
  highlightSpecialChars,
  keymap,
  lineNumbers,
} from '@codemirror/view'
import { defaultKeymap, history, historyKeymap, indentWithTab, toggleComment } from '@codemirror/commands'
import { bracketMatching, foldGutter, foldKeymap, indentOnInput } from '@codemirror/language'
import { lintGutter } from '@codemirror/lint'
import { search } from '@codemirror/search'
import type { WorkspaceDiagnosticEntry } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { inferIdeLanguage } from '@/lib/codeHighlight'
import { isMac } from '@/keymap'
import { Badge } from '@/components/ui/badge'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { commentTokensExtensionForLang, resolveCm6Language } from './cm6Languages'
import { createWorkspaceDiagnosticsLinter } from './cm6LintAdapter'
import { hexagonEditorTheme, hexagonSyntaxHighlighting } from './cm6Theme'
import { inspectLargeFileGuard } from './largeFileGuard'
import { createShikiViewportPlugin } from './shikiViewportPlugin'
import { IdeFindBar } from './IdeFindBar'
import { IdeSelectionPill } from './IdeSelectionPill'

export interface Cm6SelectionSnippet {
  startLine: number
  endLine: number
  text: string
}

export interface Cm6SurfaceHandle {
  focus: () => void
  openFind: (withReplace?: boolean) => void
  openGotoLine: () => void
  toggleWordWrap: () => void
  getView: () => EditorView | null
}

export interface Cm6CodeSurfaceProps {
  scopeKey?: string
  relPath: string
  value: string
  byteLength?: number
  readOnly: boolean
  highlightedLine: number | null
  jumpTarget: { path: string; line: number; col?: number; nonce: number } | null
  diagnostics?: readonly WorkspaceDiagnosticEntry[]
  wordWrap: boolean
  onToggleWordWrap?: () => void
  onChange: (next: string) => void
  onSelectSnippet: (snippet: Cm6SelectionSnippet | null) => void
  onCursorChange?: (pos: { line: number; col: number }) => void
  onGuardChange?: (active: boolean) => void
  onViewReady?: (stateKey: string) => void
  onQuoteToChat?: (snippet: Cm6SelectionSnippet) => void
  onAskAi?: (snippet: Cm6SelectionSnippet) => void
  onGotoDefinition?: (pos: { line: number; character: number }) => void
  onSaveShortcut: () => void
}

const setJumpLineEffect = StateEffect.define<number | null>()
const stateSwitchedEffect = StateEffect.define<null>()

const jumpLineField = StateField.define<{ line: number | null; decorations: DecorationSet }>({
  create() {
    return { line: null, decorations: Decoration.none }
  },
  update(value, tr) {
    let line = value.line
    let changed = tr.docChanged
    for (const effect of tr.effects) {
      if (effect.is(setJumpLineEffect)) {
        line = effect.value
        changed = true
      }
    }
    if (!changed) return value
    if (line === null || line < 1 || line > tr.state.doc.lines) {
      return { line: null, decorations: Decoration.none }
    }
    const builder = new RangeSetBuilder<Decoration>()
    const lineObj = tr.state.doc.line(line)
    builder.add(lineObj.from, lineObj.from, Decoration.line({ class: 'hx-cm-jump-line' }))
    return { line, decorations: builder.finish() }
  },
  provide: (field) => EditorView.decorations.from(field, (val) => val.decorations),
})

export const MAX_SAVED_STATES = 8 as const

function rememberEditorState(store: Map<string, EditorState>, key: string, state: EditorState): void {
  store.delete(key)
  store.set(key, state)
  if (store.size > MAX_SAVED_STATES) {
    const oldest = store.keys().next().value
    if (oldest !== undefined) store.delete(oldest)
  }
}

export const Cm6CodeSurface = forwardRef<Cm6SurfaceHandle, Cm6CodeSurfaceProps>(function Cm6CodeSurface(
  {
    scopeKey = 'default',
    relPath,
    value,
    byteLength,
    readOnly,
    highlightedLine,
    jumpTarget,
    diagnostics,
    wordWrap,
    onToggleWordWrap,
    onChange,
    onSelectSnippet,
    onCursorChange,
    onGuardChange,
    onViewReady,
    onQuoteToChat,
    onAskAi,
    onGotoDefinition,
    onSaveShortcut,
  },
  ref,
) {
  const { t } = useTranslation()
  const openIdeTabs = useAppStore((s) => s.ideOpenTabs)
  const prevOpenIdeTabsRef = useRef<readonly string[]>(openIdeTabs)
  const containerRef = useRef<HTMLDivElement | null>(null)
  const editorHostRef = useRef<HTMLDivElement | null>(null)
  const viewRef = useRef<EditorView | null>(null)
  const savedStatesRef = useRef<Map<string, EditorState>>(new Map())
  const stateKeyRef = useRef<string>('')
  const suppressOnChangeRef = useRef(false)
  const lastConsumedJumpNonceRef = useRef<number | null>(null)
  const highlightedLineRef = useRef<number | null>(highlightedLine)
  highlightedLineRef.current = highlightedLine
  const jumpRecenterCleanupRef = useRef<(() => void) | null>(null)

  const readOnlyCompRef = useRef(new Compartment())
  const languageCompRef = useRef(new Compartment())
  const shikiCompRef = useRef(new Compartment())
  const wordWrapCompRef = useRef(new Compartment())
  const lintCompRef = useRef(new Compartment())
  const gutterCompRef = useRef(new Compartment())

  const [findOpen, setFindOpen] = useState(false)
  const [replaceExpanded, setReplaceExpanded] = useState(false)
  const [findFocusNonce, setFindFocusNonce] = useState(0)
  const [findSeed, setFindSeed] = useState('')
  const [docRevision, setDocRevision] = useState(0)
  const [gotoOpen, setGotoOpen] = useState(false)
  const [gotoInput, setGotoInput] = useState('')
  const gotoInputRef = useRef<HTMLInputElement | null>(null)

  const [pillState, setPillState] = useState<{
    visible: boolean
    left: number
    top: number
    snippet: Cm6SelectionSnippet | null
  }>({ visible: false, left: 0, top: 0, snippet: null })

  const onViewReadyRef = useRef(onViewReady)
  onViewReadyRef.current = onViewReady

  const callbacksRef = useRef({
    onChange,
    onSelectSnippet,
    onCursorChange,
    onSaveShortcut,
    onToggleWordWrap,
    onQuoteToChat,
    onAskAi,
    onGotoDefinition,
  })
  callbacksRef.current = {
    onChange,
    onSelectSnippet,
    onCursorChange,
    onSaveShortcut,
    onToggleWordWrap,
    onQuoteToChat,
    onAskAi,
    onGotoDefinition,
  }

  const guard = useMemo(() => inspectLargeFileGuard(value, byteLength), [value, byteLength])
  const lang = useMemo(() => inferIdeLanguage(relPath), [relPath])
  const langResolution = useMemo(() => resolveCm6Language(lang), [lang])
  const effectiveWordWrap = wordWrap && !guard.active
  const stateKey = `${scopeKey}:${relPath}`

  useEffect(() => {
    onGuardChange?.(guard.active)
  }, [guard.active, onGuardChange])

  const openFindBar = useCallback((withReplace = false) => {
    const view = viewRef.current
    let nextSeed = ''
    if (view) {
      const sel = view.state.selection.main
      if (sel.to > sel.from && sel.to - sel.from <= 256) {
        const selected = view.state.doc.sliceString(sel.from, sel.to)
        if (!selected.includes('\n')) nextSeed = selected
      }
    }
    setFindSeed(nextSeed)
    setFindOpen(true)
    setReplaceExpanded(withReplace)
    setFindFocusNonce((n) => n + 1)
  }, [])

  const openGotoLineBar = useCallback(() => {
    const view = viewRef.current
    const curLine = view ? view.state.doc.lineAt(view.state.selection.main.head).number : 1
    setGotoInput(`${curLine}`)
    setGotoOpen(true)
    requestAnimationFrame(() => {
      gotoInputRef.current?.focus()
      gotoInputRef.current?.select()
    })
  }, [])

  useImperativeHandle(
    ref,
    () => ({
      focus: () => viewRef.current?.focus(),
      openFind: openFindBar,
      openGotoLine: openGotoLineBar,
      toggleWordWrap: () => callbacksRef.current.onToggleWordWrap?.(),
      getView: () => viewRef.current,
    }),
    [openFindBar, openGotoLineBar],
  )

  const computeSelectionSnippet = useCallback((view: EditorView): Cm6SelectionSnippet | null => {
    const sel = view.state.selection.main
    if (sel.empty) return null
    const text = view.state.doc.sliceString(sel.from, sel.to)
    if (!text) return null
    const startLine = view.state.doc.lineAt(sel.from).number
    const endLine = view.state.doc.lineAt(sel.to).number
    return { startLine, endLine, text }
  }, [])

  const updateSelectionPill = useCallback(
    (view: EditorView, snippet: Cm6SelectionSnippet | null) => {
      if (!snippet || (snippet.text.length < 2 && snippet.startLine === snippet.endLine)) {
        setPillState((prev) => (prev.visible ? { visible: false, left: 0, top: 0, snippet: null } : prev))
        return
      }
      const container = containerRef.current
      if (!container) return
      const sel = view.state.selection.main
      const coords = view.coordsAtPos(sel.from) ?? view.coordsAtPos(sel.head)
      const rect = container.getBoundingClientRect()
      const maxLeft = Math.max(8, rect.width - 260)
      const left = coords ? Math.min(maxLeft, Math.max(8, coords.left - rect.left)) : 12
      const rawTop = coords ? coords.top - rect.top - 34 : 12
      const top = Math.max(8, Math.min(Math.max(8, rect.height - 40), rawTop))
      setPillState({ visible: true, left, top, snippet })
    },
    [],
  )

  const syncGutterHighlight = useCallback((activeHighlightedLine: number | null) => {
    const host = editorHostRef.current
    if (!host) return
    const gutterEls = host.querySelectorAll<HTMLElement>('.cm-lineNumbers .cm-gutterElement')
    for (const el of gutterEls) {
      const num = el.textContent?.trim() ?? ''
      if (/^\d+$/.test(num)) {
        el.setAttribute('data-ide-gutter-line', num)
        if (activeHighlightedLine !== null && Number(num) === activeHighlightedLine) {
          el.setAttribute('data-ide-line-highlighted', 'true')
          el.classList.add('hx-cm-jump-gutter')
        } else {
          el.removeAttribute('data-ide-line-highlighted')
          el.classList.remove('hx-cm-jump-gutter')
        }
      }
    }
  }, [])

  const buildGutterExtension = useCallback(
    (largeGuard: boolean) => {
      if (largeGuard) return []
      return [
        lineNumbers({
          domEventHandlers: {},
          formatNumber: (lineNo) => String(lineNo),
        }),
        foldGutter(),
        EditorView.updateListener.of(() => {
          syncGutterHighlight(highlightedLineRef.current)
        }),
      ]
    },
    [syncGutterHighlight],
  )

  const buildCoreExtensions = useCallback(
    () => [
      hexagonEditorTheme,
      hexagonSyntaxHighlighting,
      highlightSpecialChars(),
      history(),
      drawSelection(),
      indentOnInput(),
      bracketMatching(),
      search(),
      jumpLineField,
      gutterCompRef.current.of(buildGutterExtension(guard.active)),
      readOnlyCompRef.current.of([
        EditorState.readOnly.of(readOnly),
        EditorView.editable.of(!readOnly),
      ]),
      wordWrapCompRef.current.of(effectiveWordWrap ? EditorView.lineWrapping : []),
      languageCompRef.current.of(
        guard.active
          ? []
          : langResolution.kind === 'shiki'
            ? commentTokensExtensionForLang(langResolution.langId)
            : [],
      ),
      shikiCompRef.current.of(
        !guard.active && langResolution.kind === 'shiki'
          ? createShikiViewportPlugin(langResolution.langId, true)
          : [],
      ),
      // S2-4B WorkspaceDiagnostics lint compartment (`@codemirror/lint` isolated inside lazy CM6 chunk).
      lintCompRef.current.of(
        guard.active ? [] : [createWorkspaceDiagnosticsLinter(diagnostics ?? []), lintGutter()],
      ),
      keymap.of([
        {
          key: 'Mod-s',
          run: () => {
            callbacksRef.current.onSaveShortcut()
            return true
          },
        },
        {
          key: 'Mod-f',
          run: () => {
            openFindBar(false)
            return true
          },
        },
        {
          key: 'Alt-Mod-f',
          run: () => {
            openFindBar(true)
            return true
          },
        },
        {
          key: 'Ctrl-g',
          run: () => {
            openGotoLineBar()
            return true
          },
        },
        {
          key: 'Alt-z',
          run: () => {
            callbacksRef.current.onToggleWordWrap?.()
            return true
          },
        },
        {
          key: 'Mod-/',
          run: toggleComment,
        },
        {
          key: 'F12',
          run: (v) => {
            if (!callbacksRef.current.onGotoDefinition) return false
            const head = v.state.selection.main.head
            const lineObj = v.state.doc.lineAt(head)
            callbacksRef.current.onGotoDefinition({
              line: lineObj.number - 1,
              character: head - lineObj.from,
            })
            return true
          },
        },
        {
          key: 'Shift-Mod-l',
          run: (v) => {
            const snippet = computeSelectionSnippet(v)
            if (snippet) {
              callbacksRef.current.onQuoteToChat?.(snippet)
              return true
            }
            return false
          },
        },
        ...foldKeymap,
        ...historyKeymap,
        ...defaultKeymap,
        indentWithTab,
      ]),
      EditorView.updateListener.of((update) => {
        const switchedState = update.transactions.some((tr) =>
          tr.effects.some((e) => e.is(stateSwitchedEffect)),
        )
        if (update.docChanged || switchedState) {
          setDocRevision((n) => n + 1)
          if (update.docChanged && !suppressOnChangeRef.current) {
            callbacksRef.current.onChange(update.state.doc.toString())
          }
        }
        if (update.focusChanged && !update.view.hasFocus) {
          setPillState((prev) => (prev.visible ? { visible: false, left: 0, top: 0, snippet: null } : prev))
        }
        if (update.selectionSet || update.docChanged) {
          const head = update.state.selection.main.head
          const lineObj = update.state.doc.lineAt(head)
          callbacksRef.current.onCursorChange?.({
            line: lineObj.number,
            col: head - lineObj.from + 1,
          })
          const snippet = computeSelectionSnippet(update.view)
          callbacksRef.current.onSelectSnippet(snippet)
          if (!snippet) {
            setPillState((prev) => (prev.visible ? { visible: false, left: 0, top: 0, snippet: null } : prev))
          }
        }
      }),
      EditorView.domEventHandlers({
        mousedown: (ev, v) => {
          const modHit = isMac ? ev.metaKey && !ev.ctrlKey : ev.ctrlKey && !ev.metaKey
          if (!modHit || ev.altKey || ev.shiftKey || ev.button !== 0 || !callbacksRef.current.onGotoDefinition) {
            return false
          }
          const pos = v.posAtCoords({ x: ev.clientX, y: ev.clientY })
          if (pos === null) return false
          ev.preventDefault()
          const lineObj = v.state.doc.lineAt(pos)
          callbacksRef.current.onGotoDefinition({
            line: lineObj.number - 1,
            character: pos - lineObj.from,
          })
          return true
        },
        mouseup: (_ev, v) => {
          updateSelectionPill(v, computeSelectionSnippet(v))
          return false
        },
        keyup: (_ev, v) => {
          updateSelectionPill(v, computeSelectionSnippet(v))
          return false
        },
      }),
    ],
    // Core extension factory is invoked when mounting a fresh EditorState for a file/tab.
    // Compartment updates handle dynamic prop changes without recreating EditorView.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  )

  // Mount / switch EditorState per (scopeKey, relPath) using component-scoped cache
  // so every cached EditorState belongs strictly to this mount's live Compartments & closures.
  useEffect(() => {
    const host = editorHostRef.current
    if (!host) return

    // Save outgoing state before switching tabs/files within this live mount.
    if (viewRef.current && stateKeyRef.current && stateKeyRef.current !== stateKey) {
      rememberEditorState(savedStatesRef.current, stateKeyRef.current, viewRef.current.state)
    }

    const cached = savedStatesRef.current.get(stateKey)
    let nextState: EditorState
    if (cached && cached.doc.toString() === value) {
      nextState = cached
    } else {
      nextState = EditorState.create({
        doc: value,
        extensions: buildCoreExtensions(),
      })
    }

    if (!viewRef.current) {
      viewRef.current = new EditorView({
        state: nextState,
        parent: host,
      })
    } else if (stateKeyRef.current !== stateKey) {
      viewRef.current.setState(nextState)
    }
    stateKeyRef.current = stateKey

    const view = viewRef.current
    const head = view.state.selection.main.head
    const lineObj = view.state.doc.lineAt(head)
    callbacksRef.current.onCursorChange?.({ line: lineObj.number, col: head - lineObj.from + 1 })
    setPillState({ visible: false, left: 0, top: 0, snippet: null })

    // Reconcile compartments immediately on state mount/switch and bump docRevision for IdeFindBar.
    view.dispatch({
      effects: [
        readOnlyCompRef.current.reconfigure([
          EditorState.readOnly.of(readOnly),
          EditorView.editable.of(!readOnly),
        ]),
        wordWrapCompRef.current.reconfigure(effectiveWordWrap ? EditorView.lineWrapping : []),
        gutterCompRef.current.reconfigure(buildGutterExtension(guard.active)),
        lintCompRef.current.reconfigure(
          guard.active ? [] : [createWorkspaceDiagnosticsLinter(diagnostics ?? []), lintGutter()],
        ),
        setJumpLineEffect.of(highlightedLineRef.current),
        stateSwitchedEffect.of(null),
      ],
    })
    onViewReadyRef.current?.(stateKey)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stateKey])

  // Evict closed tabs from component-scoped CM6 EditorState cache immediately (D16.3).
  useEffect(() => {
    const prev = prevOpenIdeTabsRef.current
    prevOpenIdeTabsRef.current = openIdeTabs
    if (prev.length === 0) return
    const currentSet = new Set(openIdeTabs)
    for (const oldPath of prev) {
      if (!currentSet.has(oldPath)) {
        savedStatesRef.current.delete(`${scopeKey}:${oldPath}`)
      }
    }
  }, [openIdeTabs, scopeKey])

  // Unmount cleanup: destroy EditorView and clear component-scoped EditorState cache.
  useEffect(() => {
    const savedStates = savedStatesRef.current
    return () => {
      jumpRecenterCleanupRef.current?.()
      jumpRecenterCleanupRef.current = null
      savedStates.clear()
      if (viewRef.current) {
        viewRef.current.destroy()
        viewRef.current = null
      }
    }
  }, [])

  // Sync external `value` changes (e.g. disk reload, candidate restore) WITHOUT clobbering typing undo stack.
  useEffect(() => {
    const view = viewRef.current
    if (!view) return
    const currentDoc = view.state.doc.toString()
    if (currentDoc === value) return
    suppressOnChangeRef.current = true
    try {
      view.dispatch({
        changes: { from: 0, to: currentDoc.length, insert: value },
      })
      const head = view.state.selection.main.head
      const lineObj = view.state.doc.lineAt(head)
      callbacksRef.current.onCursorChange?.({ line: lineObj.number, col: head - lineObj.from + 1 })
    } finally {
      suppressOnChangeRef.current = false
    }
  }, [value])

  // Sync readOnly, wordWrap, gutter, and lint compartments (highlightedLine excluded so line jumps
  // NEVER rebuild gutterCompRef or lintCompRef).
  useEffect(() => {
    const view = viewRef.current
    if (!view) return
    view.dispatch({
      effects: [
        readOnlyCompRef.current.reconfigure([
          EditorState.readOnly.of(readOnly),
          EditorView.editable.of(!readOnly),
        ]),
        wordWrapCompRef.current.reconfigure(effectiveWordWrap ? EditorView.lineWrapping : []),
        gutterCompRef.current.reconfigure(buildGutterExtension(guard.active)),
        lintCompRef.current.reconfigure(
          guard.active ? [] : [createWorkspaceDiagnosticsLinter(diagnostics ?? []), lintGutter()],
        ),
      ],
    })
    syncGutterHighlight(highlightedLineRef.current)
    const rafId = requestAnimationFrame(() => syncGutterHighlight(highlightedLineRef.current))
    return () => cancelAnimationFrame(rafId)
  }, [readOnly, effectiveWordWrap, guard.active, diagnostics, buildGutterExtension, syncGutterHighlight])

  // Sync highlightedLine via lightweight setJumpLineEffect ONLY (0 compartment rebuilds).
  useEffect(() => {
    const view = viewRef.current
    if (!view) return
    view.dispatch({
      effects: [setJumpLineEffect.of(highlightedLine)],
    })
    syncGutterHighlight(highlightedLine)
    const rafId = requestAnimationFrame(() => syncGutterHighlight(highlightedLine))
    return () => cancelAnimationFrame(rafId)
  }, [highlightedLine, syncGutterHighlight])

  // Dynamic Lezer loader OR Shiki visible-viewport plugin (bypassed in large-file guard mode).
  useEffect(() => {
    const view = viewRef.current
    if (!view) return
    let cancelled = false

    if (guard.active) {
      view.dispatch({
        effects: [
          languageCompRef.current.reconfigure([]),
          shikiCompRef.current.reconfigure([]),
        ],
      })
      return
    }

    if (langResolution.kind === 'lezer') {
      view.dispatch({ effects: shikiCompRef.current.reconfigure([]) })
      void langResolution.load().then((ext) => {
        if (cancelled || viewRef.current !== view) return
        const wasFocused = view.hasFocus
        if (wasFocused) view.contentDOM.blur()
        view.dispatch({ effects: languageCompRef.current.reconfigure(ext) })
        if (wasFocused && viewRef.current === view) view.focus()
      })
      return () => {
        cancelled = true
      }
    }

    if (langResolution.kind === 'shiki') {
      view.dispatch({
        effects: [
          languageCompRef.current.reconfigure(commentTokensExtensionForLang(langResolution.langId)),
          shikiCompRef.current.reconfigure(createShikiViewportPlugin(langResolution.langId, true)),
        ],
      })
      return
    }

    view.dispatch({
      effects: [
        languageCompRef.current.reconfigure([]),
        shikiCompRef.current.reconfigure([]),
      ],
    })
  }, [guard.active, langResolution, stateKey])

  // Consume external `jumpTarget` nonce once, select target line/col, scroll into view,
  // verify post-focus viewport visibility (WKWebView focus() scroll reset guard), and observe
  // viewport resizes for 250ms to perform at most one recenter when popovers/drawers close.
  useEffect(() => {
    const view = viewRef.current
    if (!view || !jumpTarget || jumpTarget.path !== relPath) return
    if (lastConsumedJumpNonceRef.current === jumpTarget.nonce) return
    lastConsumedJumpNonceRef.current = jumpTarget.nonce
    jumpRecenterCleanupRef.current?.()
    jumpRecenterCleanupRef.current = null

    const lineNum = Math.max(1, Math.min(view.state.doc.lines, jumpTarget.line))
    const lineObj = view.state.doc.line(lineNum)
    const hasExplicitCol = jumpTarget.col != null && Number.isFinite(jumpTarget.col) && jumpTarget.col >= 1
    const colPos = hasExplicitCol
      ? lineObj.from + Math.min(Math.max(0, Math.trunc(jumpTarget.col!) - 1), lineObj.length)
      : lineObj.from
    if (view.hasFocus) {
      view.contentDOM.blur()
    }
    view.dispatch({
      selection: hasExplicitCol ? { anchor: colPos, head: colPos } : { anchor: lineObj.from, head: lineObj.to },
      effects: [
        EditorView.scrollIntoView(colPos, { y: 'center' }),
        setJumpLineEffect.of(lineNum),
      ],
    })
    view.requestMeasure()
    view.focus()

    let disposed = false
    let rafId: number | null = null
    let resizeObserver: ResizeObserver | null = null
    let resizeTimer: ReturnType<typeof setTimeout> | null = null

    const ensureTargetVisible = (v: EditorView) => {
      const safePos = Math.max(0, Math.min(v.state.doc.length, colPos))
      const scroller = v.scrollDOM
      const clientHeight = scroller.clientHeight
      if (clientHeight <= 0) return
      let block: { top: number; bottom: number; height: number } | null = null
      try {
        block = v.lineBlockAt(safePos)
      } catch {
        block = null
      }
      if (!block) {
        v.dispatch({ effects: EditorView.scrollIntoView(safePos, { y: 'center' }) })
        return
      }
      const viewTop = scroller.scrollTop
      const viewBottom = viewTop + clientHeight
      const inside = block.top >= viewTop && block.bottom <= viewBottom
      if (!inside) {
        v.dispatch({ effects: EditorView.scrollIntoView(safePos, { y: 'center' }) })
        const afterTop = scroller.scrollTop
        if (block.top < afterTop || block.bottom > afterTop + clientHeight) {
          scroller.scrollTop = Math.max(0, block.top - (clientHeight - block.height) / 2)
        }
      }
    }

    const cleanup = () => {
      if (disposed) return
      disposed = true
      if (rafId !== null) {
        cancelAnimationFrame(rafId)
        rafId = null
      }
      if (resizeTimer !== null) {
        clearTimeout(resizeTimer)
        resizeTimer = null
      }
      if (resizeObserver) {
        resizeObserver.disconnect()
        resizeObserver = null
      }
      if (jumpRecenterCleanupRef.current === cleanup) {
        jumpRecenterCleanupRef.current = null
      }
    }
    jumpRecenterCleanupRef.current = cleanup

    rafId = requestAnimationFrame(() => {
      rafId = null
      if (disposed || viewRef.current !== view) return
      ensureTargetVisible(view)
    })

    const host = editorHostRef.current
    if (host && typeof ResizeObserver !== 'undefined') {
      const initRect = host.getBoundingClientRect()
      const initW = initRect.width
      const initH = initRect.height
      let recenteredOnResize = false
      resizeObserver = new ResizeObserver((entries) => {
        if (disposed || recenteredOnResize || viewRef.current !== view) return
        const entry = entries[0]
        if (
          entry &&
          initH > 0 &&
          Math.abs(entry.contentRect.width - initW) < 1 &&
          Math.abs(entry.contentRect.height - initH) < 1
        ) {
          return
        }
        recenteredOnResize = true
        ensureTargetVisible(view)
        resizeObserver?.disconnect()
        resizeObserver = null
        if (resizeTimer !== null) {
          clearTimeout(resizeTimer)
          resizeTimer = null
        }
      })
      resizeObserver.observe(host)
      resizeTimer = setTimeout(() => {
        resizeTimer = null
        if (resizeObserver) {
          resizeObserver.disconnect()
          resizeObserver = null
        }
      }, 250)
    }
  }, [jumpTarget, relPath])

  const submitGotoLine = () => {
    const view = viewRef.current
    if (!view) return
    const cleaned = gotoInput.trim().replace(/^:/, '')
    const parts = cleaned.split(':')
    const rawLine = Number.parseInt(parts[0] ?? '', 10)
    const rawCol = parts[1] ? Number.parseInt(parts[1], 10) : 1
    if (Number.isFinite(rawLine) && rawLine >= 1) {
      const lineNum = Math.max(1, Math.min(view.state.doc.lines, rawLine))
      const lineObj = view.state.doc.line(lineNum)
      const colOffset = Number.isFinite(rawCol) && rawCol >= 1 ? Math.min(rawCol - 1, lineObj.length) : 0
      const pos = lineObj.from + colOffset
      view.dispatch({
        selection: { anchor: pos, head: pos },
        effects: EditorView.scrollIntoView(pos, { y: 'center' }),
      })
    }
    setGotoOpen(false)
    requestAnimationFrame(() => view.focus())
  }

  return (
    <div
      ref={containerRef}
      data-slot="ide-code-surface"
      data-ide-surface-mode={guard.active ? 'large-plain' : 'highlighted'}
      data-ide-lang={lang}
      data-ide-word-wrap={effectiveWordWrap ? 'on' : 'off'}
      className="ide-code-surface relative flex min-h-0 flex-1 flex-col overflow-hidden bg-surface"
    >
      {/* INV-V38-IDE-01 Calm Large-File / Long-Line Guardrail Banner */}
      {guard.active && (
        <div
          data-ide-large-file-bar
          className="flex shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-inset px-3 py-1 text-[11px] text-ink-3"
        >
          <Tooltip>
            <TooltipTrigger asChild>
              <span tabIndex={0} className="inline-flex">
                <Badge variant="neutral" data-ide-large-file-badge>
                  {t('ide.largeFileGuardBadge')}
                </Badge>
              </span>
            </TooltipTrigger>
            <TooltipContent side="bottom">{t('ide.largeFileGuardTooltip')}</TooltipContent>
          </Tooltip>
          <span className="truncate font-mono tabular-nums">{t('ide.largeFileGuardTooltip')}</span>
        </div>
      )}

      {/* Lightweight Goto Line (:line[:col]) Top Input (⌃G) */}
      {gotoOpen && (
        <div
          data-slot="ide-goto-line-bar"
          className="absolute top-2 left-1/2 z-20 flex w-[220px] -translate-x-1/2 items-center gap-1.5 rounded-[var(--r-card)] bg-surface px-2.5 py-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line-strong"
        >
          <span className="font-mono text-[11px] text-ink-3">:</span>
          <input
            ref={gotoInputRef}
            type="text"
            value={gotoInput}
            data-ide-goto-line-input
            aria-label={t('ide.gotoLinePlaceholder')}
            placeholder={t('ide.gotoLinePlaceholder')}
            onChange={(e) => setGotoInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                submitGotoLine()
              } else if (e.key === 'Escape') {
                e.preventDefault()
                setGotoOpen(false)
                requestAnimationFrame(() => viewRef.current?.focus())
              }
            }}
            onBlur={() => setGotoOpen(false)}
            className="h-6 min-w-0 flex-1 bg-transparent font-mono text-[12px] text-ink outline-none placeholder:text-ink-3"
          />
        </div>
      )}

      {/* Floating Top-Right D37 Find & Replace Bar (⌘F / ⌥⌘F) */}
      <IdeFindBar
        view={viewRef.current}
        stateKey={stateKey}
        docRevision={docRevision}
        open={findOpen}
        replaceExpanded={replaceExpanded}
        readOnly={readOnly}
        initialQuery={findSeed}
        focusNonce={findFocusNonce}
        onToggleReplace={() => setReplaceExpanded((v) => !v)}
        onExpandReplace={() => setReplaceExpanded(true)}
        onClose={() => setFindOpen(false)}
      />

      {/* AI-Native Selection Pill */}
      <IdeSelectionPill
        visible={pillState.visible && !findOpen}
        left={pillState.left}
        top={pillState.top}
        onQuoteToChat={() => {
          if (pillState.snippet) callbacksRef.current.onQuoteToChat?.(pillState.snippet)
          setPillState({ visible: false, left: 0, top: 0, snippet: null })
        }}
        onAskAi={() => {
          if (pillState.snippet) callbacksRef.current.onAskAi?.(pillState.snippet)
          setPillState({ visible: false, left: 0, top: 0, snippet: null })
        }}
      />

      {/* CodeMirror 6 Mount Host */}
      <div
        ref={editorHostRef}
        data-slot="ide-cm6-host"
        className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
      />
    </div>
  )
})

export default Cm6CodeSurface
