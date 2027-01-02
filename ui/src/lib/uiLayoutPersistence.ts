// V416 §7 (INV-V416-SEC7-01..05): Warm-resume UI layout persistence (lastActiveSessionId &
// sidebarCollapsed) with strict 3-key zero-plaintext allowlist sanitization and exit flush.
import type { SessionId } from '@hexagon/protocol-ts'

export const UI_LAYOUT_STORAGE_KEY = 'hexagon.uiLayout.v1' as const

export const SAFE_SESSION_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/

export interface PersistedUiLayoutV1 {
  v: 1
  lastActiveSessionId: string | null
  sidebarCollapsed: boolean
}

const DEFAULT_PERSISTED_UI_LAYOUT: PersistedUiLayoutV1 = {
  v: 1,
  lastActiveSessionId: null,
  sidebarCollapsed: false,
}

export function sanitizeSessionIdForStorage(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  const trimmed = raw.trim()
  return SAFE_SESSION_ID_RE.test(trimmed) ? trimmed : null
}

export function sanitizePersistedUiLayout(raw: unknown): PersistedUiLayoutV1 {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    return { ...DEFAULT_PERSISTED_UI_LAYOUT }
  }
  const rec = raw as Record<string, unknown>
  if (rec.v !== 1) {
    return { ...DEFAULT_PERSISTED_UI_LAYOUT }
  }
  const lastActiveSessionId = sanitizeSessionIdForStorage(rec.lastActiveSessionId)
  const sidebarCollapsed = typeof rec.sidebarCollapsed === 'boolean' ? rec.sidebarCollapsed : false
  return {
    v: 1,
    lastActiveSessionId,
    sidebarCollapsed,
  }
}

let lastWrittenLayout: PersistedUiLayoutV1 | null = null
let lifecycleListenersBound = false

function writeLayoutToStorage(layout: PersistedUiLayoutV1): void {
  const sanitized: PersistedUiLayoutV1 = {
    v: 1,
    lastActiveSessionId: sanitizeSessionIdForStorage(layout.lastActiveSessionId),
    sidebarCollapsed: Boolean(layout.sidebarCollapsed),
  }
  lastWrittenLayout = sanitized
  try {
    if (typeof localStorage === 'undefined') return
    localStorage.setItem(UI_LAYOUT_STORAGE_KEY, JSON.stringify(sanitized))
  } catch {
    // Restricted WebView or storage quota failure: fail safely.
  }
}

export function flushPersistedUiLayoutNow(): void {
  if (!lastWrittenLayout) return
  writeLayoutToStorage(lastWrittenLayout)
}

function bindLifecycleFlushListeners(): void {
  if (lifecycleListenersBound) return
  if (typeof window === 'undefined' || typeof document === 'undefined') return
  lifecycleListenersBound = true
  const onFlushSignal = () => {
    flushPersistedUiLayoutNow()
  }
  const onVisibilityChange = () => {
    if (document.visibilityState === 'hidden') onFlushSignal()
  }
  document.addEventListener('visibilitychange', onVisibilityChange)
  window.addEventListener('pagehide', onFlushSignal)
  window.addEventListener('beforeunload', onFlushSignal)
  window.addEventListener('hex://flush-drafts', onFlushSignal)
  if ('__TAURI_INTERNALS__' in window) {
    void import('@tauri-apps/api/event')
      .then(({ listen }) => listen('hex://flush-drafts', onFlushSignal))
      .catch(() => {})
  }
}

export function readPersistedUiLayout(): PersistedUiLayoutV1 {
  bindLifecycleFlushListeners()
  try {
    if (typeof localStorage === 'undefined') return { ...DEFAULT_PERSISTED_UI_LAYOUT }
    const raw = localStorage.getItem(UI_LAYOUT_STORAGE_KEY)
    if (!raw) return { ...DEFAULT_PERSISTED_UI_LAYOUT }
    return sanitizePersistedUiLayout(JSON.parse(raw) as unknown)
  } catch {
    return { ...DEFAULT_PERSISTED_UI_LAYOUT }
  }
}

export function readPersistedSidebarCollapsed(): boolean {
  return readPersistedUiLayout().sidebarCollapsed
}

export function persistSidebarCollapsed(collapsed: boolean): boolean {
  bindLifecycleFlushListeners()
  const nextCollapsed = Boolean(collapsed)
  const current = readPersistedUiLayout()
  writeLayoutToStorage({
    v: 1,
    lastActiveSessionId: current.lastActiveSessionId,
    sidebarCollapsed: nextCollapsed,
  })
  return nextCollapsed
}

export function persistLastActiveSessionId(sessionId: string | null): void {
  bindLifecycleFlushListeners()
  if (sessionId !== null && sanitizeSessionIdForStorage(sessionId) === null) {
    return
  }
  const current = readPersistedUiLayout()
  writeLayoutToStorage({
    v: 1,
    lastActiveSessionId: sessionId === null ? null : sanitizeSessionIdForStorage(sessionId),
    sidebarCollapsed: current.sidebarCollapsed,
  })
}

export function clearPersistedLastActiveSessionIfMatches(sessionId: string): void {
  const sanitized = sanitizeSessionIdForStorage(sessionId)
  if (!sanitized) return
  const current = readPersistedUiLayout()
  if (current.lastActiveSessionId !== sanitized) return
  writeLayoutToStorage({
    v: 1,
    lastActiveSessionId: null,
    sidebarCollapsed: current.sidebarCollapsed,
  })
}

export function resolveBootstrapSessionId(
  sessions: readonly { session_id: SessionId; archived?: boolean }[],
): SessionId | undefined {
  const current = readPersistedUiLayout()
  const persistedId = current.lastActiveSessionId
  if (persistedId) {
    const matched = sessions.find((s) => s.session_id === persistedId && !s.archived)
    if (matched) return matched.session_id
    writeLayoutToStorage({
      v: 1,
      lastActiveSessionId: null,
      sidebarCollapsed: current.sidebarCollapsed,
    })
  }
  return sessions.find((s) => !s.archived)?.session_id ?? sessions[0]?.session_id
}

export function clearPersistedUiLayoutStorage(): void {
  lastWrittenLayout = null
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.removeItem(UI_LAYOUT_STORAGE_KEY)
    }
  } catch {
    // Ignore storage removal errors in restricted WebView environments.
  }
}
