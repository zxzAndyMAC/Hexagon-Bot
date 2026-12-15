// Provider & brand icon component (components A13b + D32 authentic official brand SVGs).
// Supports 14 / 16 / 20 / 24 / 28 / 32 sizes with simultaneous light/dark SVG pairing (zero theme flicker).
// Missing keys fall back to neutral `--hover-2` + `cpu` or `plug` stroke glyph.
import { providerIconAsset } from '../providerIcons'
import { Icon } from './Icon'

const BOX = {
  14: { box: 'size-3.5 rounded-[3px]', glyph: 10 },
  16: { box: 'size-4 rounded-[5px]', glyph: 12 },
  20: { box: 'size-5 rounded-[5px]', glyph: 14 },
  24: { box: 'size-6 rounded-[6px]', glyph: 15 },
  28: { box: 'size-7 rounded-[var(--r-sm)]', glyph: 16 },
  32: { box: 'size-8 rounded-[var(--r-sm)]', glyph: 18 },
} as const

export type ProviderIconSize = keyof typeof BOX

export function ProviderIcon({
  iconKey,
  size = 20,
  fallback = 'cpu',
  className = '',
  urls,
}: {
  iconKey: string
  size?: ProviderIconSize
  fallback?: 'cpu' | 'plug'
  className?: string
  /** Injectable asset table for unit tests (see providerIconAsset). */
  urls?: Record<string, string>
}) {
  const asset = providerIconAsset(iconKey, urls)
  const { box, glyph } = BOX[size]
  if (!asset) {
    return (
      <span
        data-provider-icon="neutral"
        aria-hidden
        className={`grid flex-none place-items-center bg-hover-2 text-ink-3 ${box} ${className}`}
      >
        <Icon name={fallback} size={glyph} style={{ width: glyph, height: glyph }} />
      </span>
    )
  }
  const img = (src: string, theme: 'light' | 'dark', cls: string) => (
    <img src={src} alt="" draggable={false} data-theme-variant={theme} className={`size-full object-contain ${cls}`} />
  )
  return (
    <span data-provider-icon={iconKey} aria-hidden className={`inline-flex flex-none ${box} ${className}`}>
      {asset.dark === asset.light ? (
        img(asset.light, 'light', '')
      ) : (
        <>
          {img(asset.light, 'light', 'dark:hidden')}
          {img(asset.dark, 'dark', 'hidden dark:block')}
        </>
      )}
    </span>
  )
}
