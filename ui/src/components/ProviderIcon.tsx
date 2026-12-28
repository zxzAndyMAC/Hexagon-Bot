// Provider & brand icon component (components A13b + D32 authentic official brand SVGs + D57 73-icon ACP/CLI registry).
// Supports 14 / 16 / 20 / 24 / 28 / 32 sizes with simultaneous light/dark SVG pairing (zero theme flicker).
// `currentColor` SVGs and `-mono.svg` companions ALWAYS render via CSS `mask-image` + `background-color: currentColor`
// (never bare `<img src>`) so icons stay crisp on both light and dark themes with zero raw HTML injection.
import type { CSSProperties } from 'react'
import { providerIconAsset, type ProviderIconRenderMode } from '../providerIcons'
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

function formatCssUrl(src: string): string {
  const escaped = src.replace(/\\/g, '\\\\').replace(/"/g, '\\"')
  return `url("${escaped}")`
}

function maskStyle(src: string): CSSProperties {
  const url = formatCssUrl(src)
  return {
    backgroundColor: 'currentColor',
    maskImage: url,
    WebkitMaskImage: url,
    maskRepeat: 'no-repeat',
    WebkitMaskRepeat: 'no-repeat',
    maskPosition: 'center',
    WebkitMaskPosition: 'center',
    maskSize: 'contain',
    WebkitMaskSize: 'contain',
  }
}

export function ProviderIcon({
  iconKey,
  size = 20,
  fallback = 'cpu',
  className = '',
  theme = 'auto',
  monochrome = false,
  label,
  urls,
}: {
  iconKey: string
  size?: ProviderIconSize
  fallback?: 'cpu' | 'plug'
  className?: string
  /** Optional theme override; defaults to `'auto'` (CSS-driven `[data-theme='dark']` / `[data-theme='night']`). */
  theme?: 'auto' | 'light' | 'dark'
  /** Force monochrome `currentColor` mask when a `-mono.svg` companion exists. */
  monochrome?: boolean
  /** Optional accessible label; when provided, sets `role="img"` + `aria-label` instead of `aria-hidden`. */
  label?: string
  /** Injectable asset table for unit tests (see providerIconAsset). */
  urls?: Record<string, string>
}) {
  const asset = providerIconAsset(iconKey, urls)
  const { box, glyph } = BOX[size]
  const wrapperA11y = label
    ? { role: 'img' as const, 'aria-label': label }
    : { 'aria-hidden': true as const }

  if (!asset) {
    return (
      <span
        data-provider-icon="neutral"
        {...wrapperA11y}
        className={`grid flex-none place-items-center bg-hover-2 text-ink-3 ${box} ${className}`}
      >
        <Icon name={fallback} size={glyph} style={{ width: glyph, height: glyph }} />
      </span>
    )
  }

  const lightSrc = monochrome && asset.mono ? asset.mono : asset.light
  const darkSrc = monochrome && asset.mono ? asset.mono : asset.dark
  const lightMode: ProviderIconRenderMode = monochrome && asset.mono ? 'mask' : (asset.lightMode ?? 'img')
  const darkMode: ProviderIconRenderMode = monochrome && asset.mono ? 'mask' : (asset.darkMode ?? 'img')

  const renderVariant = (
    src: string,
    mode: ProviderIconRenderMode,
    variant: 'light' | 'dark' | 'both',
    cls: string,
  ) => {
    if (mode === 'mask') {
      return (
        <span
          role="img"
          aria-hidden="true"
          data-theme-variant={variant}
          data-render-mode="mask"
          data-mask-src={src}
          style={maskStyle(src)}
          className={`block size-full ${cls}`}
        />
      )
    }
    return (
      <img
        src={src}
        alt=""
        draggable={false}
        data-theme-variant={variant}
        data-render-mode="img"
        className={`size-full object-contain ${cls}`}
      />
    )
  }

  const sameVariant = lightSrc === darkSrc && lightMode === darkMode

  return (
    <span
      data-provider-icon={iconKey}
      data-acp-slug={asset.acpSlug}
      {...wrapperA11y}
      className={`inline-flex flex-none ${box} ${className}`}
    >
      {theme === 'light' ? (
        renderVariant(lightSrc, lightMode, 'light', '')
      ) : theme === 'dark' ? (
        renderVariant(darkSrc, darkMode, 'dark', '')
      ) : sameVariant ? (
        renderVariant(lightSrc, lightMode, lightMode === 'mask' ? 'both' : 'light', '')
      ) : (
        <>
          {renderVariant(lightSrc, lightMode, 'light', 'dark:hidden')}
          {renderVariant(darkSrc, darkMode, 'dark', 'hidden dark:block')}
        </>
      )}
    </span>
  )
}
