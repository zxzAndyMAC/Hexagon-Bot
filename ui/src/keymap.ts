// Unified v2 keyboard shortcut registry (docs/design/spec/interaction.md §4, ADR 0051).
// Canonical format: `mod+X` (`mod` renders as ⌘ on macOS, Ctrl+ on Windows/Linux).

export type ActionId =
  | 'newChat'
  | 'viewChat'
  | 'viewBots'
  | 'viewUsage'
  | 'toggleSidebar'
  | 'toggleBrowserSidecar'
  | 'toggleSidecarFullWidth'
  | 'focusMode'
  | 'aiCreateBotOrGroup'
  | 'toggleElementAnnotate'
  | 'toggleDevTools'
  | 'pauseCua'
  | 'commandPalette'
  | 'searchHistory'
  | 'openSettings'
  | 'focusToasts'
  | 'toggleVoiceDictation'
  | 'ideToggleTree'
  | 'ideToggleDiff'
  | 'ideQuickOpen'
  | 'ideGotoLine'
  | 'ideSendSelectionToAi'
  | 'rotateContextEpoch'
  | 'unifiedThreads'

export const DEFAULTS: Record<ActionId, string> = {
  newChat: 'mod+N',
  viewChat: 'mod+1',
  viewBots: 'mod+2',
  viewUsage: 'mod+3',
  toggleSidebar: 'mod+B',
  toggleBrowserSidecar: 'alt+mod+B',
  toggleSidecarFullWidth: 'mod+\\',
  focusMode: 'mod+.',
  aiCreateBotOrGroup: 'mod+G',
  toggleElementAnnotate: 'alt+mod+E',
  toggleDevTools: 'alt+mod+I',
  pauseCua: 'shift+mod+.',
  commandPalette: 'mod+K',
  searchHistory: 'shift+mod+F',
  openSettings: 'mod+,',
  focusToasts: 'F6',
  toggleVoiceDictation: 'alt+shift+V',
  ideToggleTree: 'shift+mod+E',
  ideToggleDiff: 'alt+mod+D',
  ideQuickOpen: 'mod+P',
  ideGotoLine: 'ctrl+G',
  ideSendSelectionToAi: 'shift+mod+L',
  rotateContextEpoch: 'shift+mod+K',
  unifiedThreads: 'shift+mod+U',
}

// Prefer userAgentData when available; fall back to navigator.userAgent sniffing.
const uaData =
  typeof navigator !== 'undefined'
    ? (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData
    : undefined
export const isMac =
  typeof navigator === 'undefined'
    ? false
    : uaData
      ? uaData.platform === 'macOS'
      : /Mac|iPhone|iPad/.test(navigator.userAgent)

/** Ordered action list for palette & keymap inspection. */
export const ACTIONS: { id: ActionId; labelKey: string }[] = [
  { id: 'newChat', labelKey: 'keys.newChat' },
  { id: 'viewChat', labelKey: 'keys.viewChat' },
  { id: 'viewBots', labelKey: 'keys.viewBots' },
  { id: 'viewUsage', labelKey: 'keys.viewUsage' },
  { id: 'toggleSidebar', labelKey: 'keys.toggleSidebar' },
  { id: 'toggleBrowserSidecar', labelKey: 'keys.toggleBrowserSidecar' },
  { id: 'toggleSidecarFullWidth', labelKey: 'keys.toggleSidecarFullWidth' },
  { id: 'focusMode', labelKey: 'keys.focusMode' },
  { id: 'aiCreateBotOrGroup', labelKey: 'keys.aiCreateBotOrGroup' },
  { id: 'toggleElementAnnotate', labelKey: 'keys.toggleElementAnnotate' },
  { id: 'toggleDevTools', labelKey: 'keys.toggleDevTools' },
  { id: 'pauseCua', labelKey: 'keys.pauseCua' },
  { id: 'commandPalette', labelKey: 'keys.commandPalette' },
  { id: 'searchHistory', labelKey: 'keys.searchHistory' },
  { id: 'openSettings', labelKey: 'keys.openSettings' },
  { id: 'focusToasts', labelKey: 'keys.focusToasts' },
  { id: 'toggleVoiceDictation', labelKey: 'keys.toggleVoiceDictation' },
  { id: 'ideToggleTree', labelKey: 'keys.ideToggleTree' },
  { id: 'ideToggleDiff', labelKey: 'keys.ideToggleDiff' },
  { id: 'ideQuickOpen', labelKey: 'keys.ideQuickOpen' },
  { id: 'ideGotoLine', labelKey: 'keys.ideGotoLine' },
  { id: 'ideSendSelectionToAi', labelKey: 'keys.ideSendSelectionToAi' },
  { id: 'rotateContextEpoch', labelKey: 'keys.rotateContextEpoch' },
  { id: 'unifiedThreads', labelKey: 'keys.unifiedThreads' },
]

export function bindingFor(a: ActionId): string {
  if (typeof localStorage === 'undefined') return DEFAULTS[a]
  return localStorage.getItem(`hexagon.key.${a}`) ?? DEFAULTS[a]
}

export function setBinding(a: ActionId, b: string): void {
  if (typeof localStorage !== 'undefined') {
    localStorage.setItem(`hexagon.key.${a}`, b)
  }
}

export function resetBinding(a: ActionId): void {
  if (typeof localStorage !== 'undefined') {
    localStorage.removeItem(`hexagon.key.${a}`)
  }
}

function shortcutKey(e: KeyboardEvent | React.KeyboardEvent, mac = isMac): string {
  // macOS Option alters printable characters (e.g., Opt+B -> ∫, Opt+E -> Dead, Opt+Shift+V -> ◊).
  if (mac && e.altKey && /^(Key[A-Z]|Digit[0-9])$/.test(e.code)) {
    return e.code.replace(/^(Key|Digit)/, '').toLowerCase()
  }
  // Shift+. yields '>' on US keyboards; normalize back to '.'.
  if (e.shiftKey && (e.code === 'Period' || e.key === '>')) {
    return '.'
  }
  if (e.code === 'Backslash') {
    return '\\'
  }
  if (e.shiftKey && (e.code === 'BracketLeft' || e.code === 'BracketRight')) {
    return e.code === 'BracketLeft' ? '[' : ']'
  }
  return e.key === ' ' ? 'space' : e.key.length === 1 ? e.key.toLowerCase() : e.key
}

/** KeyboardEvent -> canonical `mod+x`; returns null for bare modifier keys. */
export function normalizeEvent(e: KeyboardEvent | React.KeyboardEvent, mac = isMac): string | null {
  if (['Meta', 'Control', 'Shift', 'Alt'].includes(e.key)) return null
  const mods: string[] = []
  if (e.altKey) mods.push('alt')
  if (e.shiftKey) mods.push('shift')
  if (mac ? e.metaKey : e.ctrlKey) mods.push('mod')
  else if (mac && e.ctrlKey) mods.push('ctrl')
  const key = shortcutKey(e, mac)
  return [...mods, key].join('+')
}

/** `mod+Enter` -> `⌘↵` (macOS) / `Ctrl+Enter` (Windows/Linux). */
export function formatBinding(b: string, mac = isMac): string {
  const parts = b.split('+')
  const key = parts[parts.length - 1]
  const mods = parts.slice(0, -1)
  const sym = (m: string) =>
    m === 'mod'
      ? mac
        ? '⌘'
        : 'Ctrl+'
      : m === 'ctrl'
        ? mac
          ? '⌃'
          : 'Ctrl+'
        : m === 'shift'
          ? mac
            ? '⇧'
            : 'Shift+'
          : m === 'alt'
            ? mac
              ? '⌥'
              : 'Alt+'
            : m
  const keySym =
    (
      {
        Enter: mac ? '↵' : 'Enter',
        Backspace: mac ? '⌫' : 'Backspace',
        Escape: 'Esc',
        '\\': '\\',
        '.': '.',
        ArrowUp: '↑',
        ArrowDown: '↓',
        ArrowLeft: '←',
        ArrowRight: '→',
      } as Record<string, string>
    )[key] ?? key.toUpperCase()
  return mods.map(sym).join('') + keySym
}

/** Checks whether a keyboard event matches a canonical binding string. */
export function matches(e: KeyboardEvent | React.KeyboardEvent, binding: string, mac = isMac): boolean {
  const parts = binding.split('+')
  const key = parts[parts.length - 1].toLowerCase()
  const wantMod = parts.includes('mod')
  const wantCtrl = parts.includes('ctrl')
  const wantShift = parts.includes('shift')
  const wantAlt = parts.includes('alt')
  if (wantCtrl) {
    // Explicit Control binding (e.g. `ctrl+G`): requires ctrlKey on all platforms, forbids metaKey unless mod also requested.
    if (!e.ctrlKey) return false
    if (mac && e.metaKey !== wantMod) return false
  } else {
    // Fail-closed platform modifier check: macOS mod = metaKey only, non-mac mod = ctrlKey only.
    const modHit = mac ? e.metaKey : e.ctrlKey
    const otherMod = mac ? e.ctrlKey : e.metaKey
    if (modHit !== wantMod || otherMod) return false
  }
  if (e.shiftKey !== wantShift) return false
  if (e.altKey !== wantAlt) return false
  const evKey = shortcutKey(e, mac).toLowerCase()
  return evKey === key.toLowerCase()
}

export interface IdeWorkbenchSearchContext {
  sidecarOpen: boolean
  activeWorkbenchTabKind: string | null
  hasWorkspaceScope: boolean
}

const NON_IDE_SEARCH_FOCUS_SELECTOR = [
  '[data-composer-input]',
  '[data-slot="chat-composer"]',
  '[data-slot="sidebar-search"]',
  '[data-sidebar-search]',
  '[data-sidebar-search-input]',
  'aside[data-slot="sidebar"]',
  '[data-slot="session-list"]',
].join(', ')

/**
 * INV-V38-KEY-01 + V41-P1-9 deterministic `shift+mod+F` focus-scope arbitration:
 * - Always false when a global modal is open.
 * - Always true when focus sits inside `[data-hex-ide-workbench="true"]`.
 * - When `ideCtx` indicates the IDE tab is open with a bound workspace, also routes `shift+mod+F`
 *   to workspace search unless focus is explicitly inside sidebar history search or chat composer
 *   (so `Esc` from `⌘P` landing on `document.body` stays in workspace search).
 */
export function isIdeWorkbenchSearchFocus(
  activeEl: Element | null = typeof document !== 'undefined' ? document.activeElement : null,
  hasGlobalModal?: boolean,
  ideCtx?: IdeWorkbenchSearchContext,
): boolean {
  const modalOpen =
    hasGlobalModal ??
    (typeof document !== 'undefined' &&
      Boolean(
        document.querySelector(
          '[data-slot="dialog-content"], [data-slot="alert-dialog-content"], [data-slot="ide-drop-conflict-modal"], [data-slot="ide-trash-confirm-modal"]',
        ),
      ))
  if (modalOpen) return false
  if (activeEl && typeof (activeEl as HTMLElement).closest === 'function') {
    if (activeEl.closest('[data-hex-ide-workbench="true"]')) return true
  }
  if (ideCtx && ideCtx.sidecarOpen && ideCtx.activeWorkbenchTabKind === 'ide' && ideCtx.hasWorkspaceScope) {
    if (!activeEl || activeEl === document.body || activeEl === document.documentElement) {
      return true
    }
    if (typeof (activeEl as HTMLElement).closest === 'function') {
      if (activeEl.closest(NON_IDE_SEARCH_FOCUS_SELECTOR)) return false
      if (activeEl.closest('[data-slot="workbench-pane"], [data-slot="sidecar"]')) return true
    }
  }
  return false
}

/**
 * INV-V44-12 + INV-V38-KEY-01: When the workbench is collapsed (`!sidecarOpen`) and a workspace is bound,
 * pressing `shift+mod+F` outside sidebar search / composer / editable inputs expands the IDE workbench
 * directly into Workspace Search (matching `mod+P` and `shift+mod+E`), while preserving global chat
 * search whenever focus sits inside sidebar/composer/inputs or no workspace is bound.
 */
export function shouldExpandIdeSearchOnShortcut(
  activeEl: Element | null = typeof document !== 'undefined' ? document.activeElement : null,
  hasGlobalModal?: boolean,
  ideCtx?: IdeWorkbenchSearchContext,
): boolean {
  if (!ideCtx || !ideCtx.hasWorkspaceScope) return false
  if (isIdeWorkbenchSearchFocus(activeEl, hasGlobalModal, ideCtx)) return true
  const modalOpen =
    hasGlobalModal ??
    (typeof document !== 'undefined' &&
      Boolean(
        document.querySelector(
          '[data-slot="dialog-content"], [data-slot="alert-dialog-content"], [data-slot="ide-drop-conflict-modal"], [data-slot="ide-trash-confirm-modal"]',
        ),
      ))
  if (modalOpen) return false
  if (!ideCtx.sidecarOpen) {
    if (!activeEl || activeEl === document.body || activeEl === document.documentElement) {
      return true
    }
    if (typeof (activeEl as HTMLElement).closest === 'function' && activeEl.closest(NON_IDE_SEARCH_FOCUS_SELECTOR)) {
      return false
    }
    if (isEditableTarget(activeEl)) return false
    return true
  }
  return false
}

export function isComposingEvent(e: KeyboardEvent | React.KeyboardEvent): boolean {
  const native = 'nativeEvent' in e ? e.nativeEvent : e
  return Boolean(native.isComposing || (native as KeyboardEvent).keyCode === 229)
}

export function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false
  const tag = target.tagName
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return true
  if (target.isContentEditable) return true
  return Boolean(target.closest('[contenteditable="true"]'))
}
