// 键位注册表：action id → 规范形 `mod+X`。
// mod 渲染按平台展开：macOS ⌘，其他 Ctrl。

export type ActionId =
  | 'commandPalette'
  | 'toggleSidebar'
  | 'toggleCanvas'
  | 'focusMode'
  | 'closeTab'
  | 'nextTab'
  | 'prevTab'
  | 'settings'
  | 'focusToasts'

const DEFAULTS: Record<ActionId, string> = {
  commandPalette: 'mod+K',
  toggleSidebar: 'mod+B',
  toggleCanvas: 'alt+mod+B',
  focusMode: 'mod+.',
  closeTab: 'mod+W',
  nextTab: 'mod+shift+]',
  prevTab: 'mod+shift+[',
  settings: 'mod+,',
  focusToasts: 'F6',
}

// navigator.platform 已弃用（MDN）：优先 userAgentData；
// 无该字段的浏览器退到 UA 嗅探。仅用于 ⌘/Ctrl 展示与红绿灯让位——
// 判错的代价是视觉错位，不是功能失效，容错优先。
const uaData = (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData
export const isMac = uaData ? uaData.platform === 'macOS' : /Mac|iPhone|iPad/.test(navigator.userAgent)

/** 设置页「键盘」分区的全量动作表（顺序 = 展示顺序） */
export const ACTIONS: { id: ActionId; labelKey: string }[] = [
  { id: 'commandPalette', labelKey: 'keys.palette' },
  { id: 'toggleSidebar', labelKey: 'keys.sidebar' },
  { id: 'toggleCanvas', labelKey: 'keys.canvas' },
  { id: 'focusMode', labelKey: 'keys.focusMode' },
  { id: 'closeTab', labelKey: 'keys.closeTab' },
  { id: 'nextTab', labelKey: 'keys.nextTab' },
  { id: 'prevTab', labelKey: 'keys.prevTab' },
  { id: 'settings', labelKey: 'keys.settings' },
  { id: 'focusToasts', labelKey: 'keys.focusToasts' },
]

export function bindingFor(a: ActionId): string {
  return localStorage.getItem(`hexagon.key.${a}`) ?? DEFAULTS[a]
}

export function setBinding(a: ActionId, b: string) {
  localStorage.setItem(`hexagon.key.${a}`, b)
}

export function resetBinding(a: ActionId) {
  localStorage.removeItem(`hexagon.key.${a}`)
}

function shortcutKey(e: KeyboardEvent | React.KeyboardEvent): string {
  // macOS Option changes key (P → ∏), so character-only matching would silently
  // disable shortcuts. Resolve only Command+Option letter/digit codes; matches
  // still checks every modifier exactly (especially Ctrl vs Command).
  if (isMac && e.metaKey && e.altKey && /^(Key[A-Z]|Digit[0-9])$/.test(e.code)) {
    return e.code.replace(/^(Key|Digit)/, '').toLowerCase()
  }
  // Shift turns [ ] into { } on US layout; restore physical bracket keys.
  if (e.shiftKey && (e.code === 'BracketLeft' || e.code === 'BracketRight')) return e.code === 'BracketLeft' ? '[' : ']'
  return e.key === ' ' ? 'space' : e.key.length === 1 ? e.key.toLowerCase() : e.key
}

/** KeyboardEvent → 规范形 `mod+x`；纯修饰键返回 null（继续等下一个键） */
export function normalizeEvent(e: KeyboardEvent | React.KeyboardEvent): string | null {
  if (['Meta', 'Control', 'Shift', 'Alt'].includes(e.key)) return null
  const mods: string[] = []
  if (e.metaKey || e.ctrlKey) mods.push('mod')
  if (e.altKey) mods.push('alt')
  if (e.shiftKey) mods.push('shift')
  const key = shortcutKey(e)
  return [...mods, key].join('+')
}

/** `mod+Enter` → `⌘↵`（mac）/ `Ctrl+Enter`（其他） */
export function formatBinding(b: string): string {
  const parts = b.split('+')
  const key = parts[parts.length - 1]
  const mods = parts.slice(0, -1)
  const sym = (m: string) =>
    m === 'mod' ? (isMac ? '⌘' : 'Ctrl+') : m === 'shift' ? (isMac ? '⇧' : 'Shift+') : m === 'alt' ? (isMac ? '⌥' : 'Alt+') : m
  const keySym = { Enter: isMac ? '↵' : 'Enter', Backspace: isMac ? '⌫' : 'Backspace', Escape: 'Esc', '\\': '\\', ArrowUp: '↑', ArrowDown: '↓', ArrowLeft: '←', ArrowRight: '→' }[key] ?? key.toUpperCase()
  return mods.map(sym).join('') + keySym
}

/** 键盘事件是否命中绑定 */
export function matches(e: KeyboardEvent | React.KeyboardEvent, binding: string): boolean {
  const parts = binding.split('+')
  const key = parts[parts.length - 1].toLowerCase()
  const wantMod = parts.includes('mod')
  const wantShift = parts.includes('shift')
  const wantAlt = parts.includes('alt')
  // mod 平台精确化：macOS 的 mod 只认 metaKey，其他平台只认 ctrlKey，
  // 且另一把修饰键不得同时按下（fail-closed，防 Ctrl+↵ 在 mac 上误触）。
  const modHit = isMac ? e.metaKey : e.ctrlKey
  const otherMod = isMac ? e.ctrlKey : e.metaKey
  if (modHit !== wantMod || otherMod) return false
  if (e.shiftKey !== wantShift) return false
  if (e.altKey !== wantAlt) return false
  const evKey = shortcutKey(e).toLowerCase()
  return evKey === key.toLowerCase()
}
