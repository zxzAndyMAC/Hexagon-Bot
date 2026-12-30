// External GitHub account avatar (components A13, item:980).
// Renders strictly daemon-reencoded local `blob:` URLs via Radix AvatarPrimitive;
// fails closed on non-`blob:` URLs and degrades to initial / GitHub icon with <= 1 load attempt per hash.
import { useEffect, useRef } from 'react'
import { Avatar as AvatarPrimitive } from 'radix-ui'
import { useAppStore } from '@/store'
import { firstGrapheme } from '@/lib/grapheme'
import { cn } from '@/lib/utils'
import { ProviderIcon } from '@/components/ProviderIcon'

const SIZE_STYLES = {
  20: { box: 'size-5 text-[10px]', icon: 14 as const },
  24: { box: 'size-6 text-[11px]', icon: 16 as const },
  28: { box: 'size-7 text-[12px]', icon: 16 as const },
} as const

export interface GitHubAvatarProps {
  size?: 20 | 24 | 28
  avatarHash?: string | null
  handle?: string | null
  title?: string
  className?: string
}

export function GitHubAvatar({
  size = 24,
  avatarHash,
  handle,
  title,
  className,
}: GitHubAvatarProps) {
  const normalizedHash = avatarHash?.trim() || null
  const blobUrl = useAppStore((s) => (normalizedHash ? s.avatarBlobUrlsByHash[normalizedHash] : undefined))
  const loadAvatarUrl = useAppStore((s) => s.loadAvatarUrl)
  const attemptedHashRef = useRef<string | null>(null)

  useEffect(() => {
    if (!normalizedHash) {
      attemptedHashRef.current = null
      return
    }
    if (attemptedHashRef.current === normalizedHash) return
    attemptedHashRef.current = normalizedHash
    if (!blobUrl) {
      void loadAvatarUrl(normalizedHash)
    }
  }, [normalizedHash, blobUrl, loadAvatarUrl])

  // Fail-closed CSP boundary: render <AvatarImage> ONLY for local `blob:` URLs (never `https://`).
  const safeBlobSrc = blobUrl && blobUrl.startsWith('blob:') ? blobUrl : null
  const cleanHandle = handle?.trim().replace(/^@/, '') ?? ''
  const initial = cleanHandle ? firstGrapheme(cleanHandle, '').toUpperCase() : ''
  const label = title ?? (handle?.trim() || 'GitHub')
  const { box, icon } = SIZE_STYLES[size]

  return (
    <AvatarPrimitive.Root
      data-slot="github-avatar"
      data-avatar-size={size}
      title={title}
      className={cn(
        'relative inline-grid shrink-0 place-items-center overflow-hidden rounded-full bg-inset font-semibold text-ink-2 ring-1 ring-line-soft select-none',
        box,
        className,
      )}
    >
      {safeBlobSrc && (
        <AvatarPrimitive.Image
          src={safeBlobSrc}
          alt={label}
          draggable={false}
          className="size-full rounded-full object-cover"
        />
      )}
      <AvatarPrimitive.Fallback
        aria-label={safeBlobSrc ? undefined : label}
        className="grid size-full place-items-center"
      >
        {initial ? (
          <span data-github-avatar-initial>{initial}</span>
        ) : (
          <ProviderIcon iconKey="github" size={icon} />
        )}
      </AvatarPrimitive.Fallback>
    </AvatarPrimitive.Root>
  )
}
