// Single-source-of-truth ObjectURL tracking & safe cleanup registry (D38 / D40).
const activeObjectUrls = new Set<string>()
let unloadHookRegistered = false

function ensureUnloadHook(): void {
  if (unloadHookRegistered || typeof window === 'undefined') return
  unloadHookRegistered = true
  window.addEventListener('beforeunload', () => {
    revokeAllTrackedObjectUrls()
  })
}

export function createTrackedObjectUrl(blob: Blob): string {
  ensureUnloadHook()
  const url = URL.createObjectURL(blob)
  activeObjectUrls.add(url)
  return url
}

export function revokeTrackedObjectUrl(url?: string): void {
  if (!url || !url.startsWith('blob:')) return
  activeObjectUrls.delete(url)
  try {
    URL.revokeObjectURL(url)
  } catch {
    // ignore already-revoked URLs
  }
}

export function revokeAllTrackedObjectUrls(): void {
  for (const url of Array.from(activeObjectUrls)) {
    try {
      URL.revokeObjectURL(url)
    } catch {
      // ignore
    }
  }
  activeObjectUrls.clear()
}

export function getTrackedObjectUrlCount(): number {
  return activeObjectUrls.size
}
