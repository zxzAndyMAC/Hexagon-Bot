// Shared daemon avatar resolver hook (B2): resolves content-addressed `avatar.hash` Blob URLs
// lazily via `loadAvatarUrl` and merges durable non-`blob:` `{ shape, zoom }` preferences.
import { useCallback, useEffect, useMemo } from 'react'
import type { Sha256Hex } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  getCustomAvatar,
  type CustomAvatarEntityKind,
  type CustomAvatarMeta,
} from './customAvatars'

export function resolveEntityAvatarMeta(
  customAvatars: Record<string, CustomAvatarMeta>,
  avatarBlobUrlsByHash: Record<Sha256Hex, string>,
  kind: CustomAvatarEntityKind,
  id: string | null | undefined,
  daemonAvatarHash?: Sha256Hex | null,
): CustomAvatarMeta | undefined {
  const stored = getCustomAvatar(customAvatars, kind, id)
  const daemonUrl = daemonAvatarHash ? avatarBlobUrlsByHash[daemonAvatarHash] : undefined
  const dataUrl = daemonUrl ?? stored?.dataUrl
  if (dataUrl) {
    return {
      dataUrl,
      shape: stored?.shape,
      zoom: stored?.zoom,
    }
  }
  if (stored?.emoji) {
    return {
      emoji: stored.emoji,
      shape: stored.shape,
    }
  }
  return undefined
}

export function useEnsureAvatarHashesLoaded(hashes: (Sha256Hex | null | undefined)[]): void {
  const avatarBlobUrlsByHash = useAppStore((s) => s.avatarBlobUrlsByHash)
  const loadAvatarUrl = useAppStore((s) => s.loadAvatarUrl)

  const missingKey = useMemo(() => {
    const missing: string[] = []
    for (const h of hashes) {
      if (h && !avatarBlobUrlsByHash[h] && !missing.includes(h)) {
        missing.push(h)
      }
    }
    return missing.join(',')
  }, [hashes, avatarBlobUrlsByHash])

  useEffect(() => {
    if (!missingKey) return
    for (const hash of missingKey.split(',')) {
      if (hash) void loadAvatarUrl(hash)
    }
  }, [missingKey, loadAvatarUrl])
}

export function useResolvedAvatar(
  kind: CustomAvatarEntityKind,
  id: string | null | undefined,
  daemonAvatarHash?: Sha256Hex | null,
): { customAvatar: CustomAvatarMeta | undefined; loading: boolean } {
  const customAvatars = useAppStore((s) => s.customAvatars)
  const avatarBlobUrlsByHash = useAppStore((s) => s.avatarBlobUrlsByHash)
  const loadAvatarUrl = useAppStore((s) => s.loadAvatarUrl)

  const cachedUrl = daemonAvatarHash ? avatarBlobUrlsByHash[daemonAvatarHash] : undefined

  useEffect(() => {
    if (daemonAvatarHash && !cachedUrl) {
      void loadAvatarUrl(daemonAvatarHash)
    }
  }, [daemonAvatarHash, cachedUrl, loadAvatarUrl])

  const customAvatar = resolveEntityAvatarMeta(customAvatars, avatarBlobUrlsByHash, kind, id, daemonAvatarHash)
  return {
    customAvatar,
    loading: Boolean(daemonAvatarHash && !cachedUrl),
  }
}

export function useAvatarResolver(hashes: (Sha256Hex | null | undefined)[]) {
  const customAvatars = useAppStore((s) => s.customAvatars)
  const avatarBlobUrlsByHash = useAppStore((s) => s.avatarBlobUrlsByHash)
  useEnsureAvatarHashesLoaded(hashes)

  return useCallback(
    (kind: CustomAvatarEntityKind, id: string | null | undefined, daemonAvatarHash?: Sha256Hex | null) =>
      resolveEntityAvatarMeta(customAvatars, avatarBlobUrlsByHash, kind, id, daemonAvatarHash),
    [customAvatars, avatarBlobUrlsByHash],
  )
}
