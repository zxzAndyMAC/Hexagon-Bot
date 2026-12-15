// Single-source-of-truth custom avatar storage keys (`bot:${id}` / `group:${id}`) & B2 blob: URL sanitizer.

export type CustomAvatarEntityKind = 'bot' | 'group'

export interface CustomAvatarMeta {
  dataUrl?: string
  shape?: 'rounded' | 'circle'
  zoom?: number
}

const EPHEMERAL_BLOB_RE = /^blob:/i

export function isEphemeralBlobUrl(url: string | null | undefined): boolean {
  return typeof url === 'string' && EPHEMERAL_BLOB_RE.test(url.trim())
}

/**
 * Strips ephemeral `blob:` URLs so `localStorage` NEVER persists dead session-scoped Blob URLs.
 * Preserves durable `{ shape, zoom }` preferences (and non-`blob:` inline data URLs if any).
 */
export function sanitizeCustomAvatarMeta(meta: CustomAvatarMeta | null | undefined): CustomAvatarMeta | null {
  if (!meta) return null
  const safeDataUrl = meta.dataUrl && !isEphemeralBlobUrl(meta.dataUrl) ? meta.dataUrl : undefined
  const next: CustomAvatarMeta = {}
  if (safeDataUrl) next.dataUrl = safeDataUrl
  if (meta.shape === 'rounded' || meta.shape === 'circle') next.shape = meta.shape
  if (typeof meta.zoom === 'number' && Number.isFinite(meta.zoom)) next.zoom = meta.zoom
  if (!next.dataUrl && next.shape === undefined && next.zoom === undefined) {
    return null
  }
  return next
}

export function sanitizeCustomAvatarMap(
  raw: Record<string, CustomAvatarMeta> | null | undefined,
): Record<string, CustomAvatarMeta> {
  if (!raw || typeof raw !== 'object') return {}
  const out: Record<string, CustomAvatarMeta> = {}
  for (const [k, v] of Object.entries(raw)) {
    const clean = sanitizeCustomAvatarMeta(v)
    if (clean) out[k] = clean
  }
  return out
}

export function customAvatarKey(kind: CustomAvatarEntityKind, id: string): string {
  return `${kind}:${id}`
}

export function customAvatarKeyForBot(botId: string): string {
  return customAvatarKey('bot', botId)
}

export function customAvatarKeyForGroup(groupId: string): string {
  return customAvatarKey('group', groupId)
}

export function getCustomAvatar(
  customAvatars: Record<string, CustomAvatarMeta>,
  kind: CustomAvatarEntityKind,
  id: string | null | undefined,
): CustomAvatarMeta | undefined {
  if (!id) return undefined
  return sanitizeCustomAvatarMeta(customAvatars[customAvatarKey(kind, id)]) ?? undefined
}
