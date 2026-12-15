// Client-side light persistence helpers (`localStorage`) + monotonic Wave 3 command IDs.
const LS_PREFIX = 'hexagon.w3.'

export function readW3Storage<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(`${LS_PREFIX}${key}`)
    if (!raw) return fallback
    return JSON.parse(raw) as T
  } catch {
    return fallback
  }
}

export function writeW3Storage(key: string, value: unknown): void {
  try {
    localStorage.setItem(`${LS_PREFIX}${key}`, JSON.stringify(value))
  } catch {
    // ignore storage quota errors
  }
}

let w3CmdCounter = 0
export function nextW3CommandId(prefix: string): string {
  w3CmdCounter += 1
  return `${prefix}-${Date.now()}-${w3CmdCounter}`
}
