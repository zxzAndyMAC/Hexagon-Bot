// Single source of truth for the official Hexagon brand icon.
// Geometry matches `crates/hex-desktop/icons/icon-source.svg` & `ui/public/favicon.svg` 100%:
// - 824x824 rounded-square plate (Apple 22.5% corner radius, rx=185.4) filled with `--ink`
// - Single centered Lucide Hexagon path (scale 24, stroke-width 1.75, round caps/joins) stroked with `--page`
// Automatically crisp in both Light and Dark themes via declared OKLCH tokens.
export const OFFICIAL_HEXAGON_ICON_PATH =
  'M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z'

export function HexagonLogo({
  size = 24,
  variant = 'badge',
  className = '',
}: {
  size?: number
  variant?: 'badge' | 'glyph'
  className?: string
}) {
  if (variant === 'glyph') {
    return (
      <svg
        data-slot="hexagon-logo"
        data-logo-source="official-app-icon"
        data-logo-variant="glyph"
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={className}
      >
        <path
          d={OFFICIAL_HEXAGON_ICON_PATH}
          stroke="currentColor"
          strokeWidth="1.75"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    )
  }

  return (
    <svg
      data-slot="hexagon-logo"
      data-logo-source="official-app-icon"
      data-logo-variant="badge"
      width={size}
      height={size}
      viewBox="0 0 824 824"
      fill="none"
      aria-hidden="true"
      className={className}
    >
      <rect x="0" y="0" width="824" height="824" rx="185.4" fill="var(--ink)" />
      <g
        transform="translate(124 124) scale(24)"
        fill="none"
        stroke="var(--page)"
        strokeWidth="1.75"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <path d={OFFICIAL_HEXAGON_ICON_PATH} />
      </g>
    </svg>
  )
}
