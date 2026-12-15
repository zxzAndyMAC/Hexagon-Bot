// Official Hexagon geometric brand mark (clean hollow isometric hexagon, zero center dot).
export function HexagonLogo({ size = 16, className = '' }: { size?: number; className?: string }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
      className={className}
    >
      <path
        d="M12 2.25L20.44 7.125V16.875L12 21.75L3.56 16.875V7.125L12 2.25Z"
        stroke="currentColor"
        strokeWidth="2.1"
        strokeLinejoin="round"
      />
      <path
        d="M12 7.2L16.16 9.6V14.4L12 16.8L7.84 14.4V9.6L12 7.2Z"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinejoin="round"
        opacity="0.72"
      />
    </svg>
  )
}
