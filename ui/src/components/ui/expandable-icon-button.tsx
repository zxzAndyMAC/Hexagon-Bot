// ExpandableIconButton (item:943 UX spec §2):
// Default pure-icon pill/button -> smooth pure-CSS grid-template-columns expansion on Hover (75ms intent)
// or keyboard :focus-visible (0ms). Zero new @keyframes, zero infinite animations, zero new OKLCH tokens.
// Disabled buttons follow Button's aria-disabled + guardInert convention, never expand, and mount
// Radix Tooltip ONLY when `disabled && disabledReason` (zero duplicate Tooltip when enabled).
import * as React from "react"
import { cn } from "@/lib/utils"
import { ShortcutKbd } from "@/components/ui/kbd"
import { Spinner } from "@/components/ui/spinner"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { guardInert } from "@/lib/inert"

export interface ExpandableIconButtonProps
  extends Omit<React.ComponentProps<"button">, "children"> {
  /** Required semantic label (used for expanded text + aria-label). */
  label: string
  /** Required 13–14px icon node (lucide-react or internal Icon). */
  icon: React.ReactNode
  /** Optional compact count badge (e.g. "1/8"); shown cleanly in both collapsed and expanded states. */
  countBadge?: string | null
  /** Optional active/pressed state (automatically maps to aria-pressed). */
  active?: boolean
  /** Visual variant: default (surface + shadow) | ghost (transparent). */
  variant?: "default" | "ghost"
  /** Size: xs (24px pill, aligns with Button xs) | sm (28px, aligns with IconButton md). */
  size?: "xs" | "sm"
  /** Optional loading state (renders spinner and guards clicks). */
  loading?: boolean
  /** Disabled reason: mounts Radix Tooltip ONLY when disabled=true and disabledReason is non-empty. */
  disabledReason?: string
  /** Optional shortcut binding rendered inline inside the expanded label (never a duplicate Tooltip). */
  shortcut?: string
  /** Force expanded label (useful for wide-screen opt-in or deterministic unit test snapshots). */
  alwaysExpanded?: boolean
}

function ExpandableIconButton({
  label,
  icon,
  countBadge,
  active,
  variant = "default",
  size = "xs",
  loading = false,
  disabled,
  disabledReason,
  shortcut,
  alwaysExpanded = false,
  onClick,
  className,
  type = "button",
  "aria-label": ariaLabelProp,
  "aria-pressed": ariaPressedProp,
  ref,
  ...rest
}: ExpandableIconButtonProps) {
  const inert = Boolean(disabled || loading)
  const badge = countBadge && countBadge.trim().length > 0 ? countBadge.trim() : null
  const computedAriaLabel = ariaLabelProp ?? (badge ? `${label} (${badge})` : label)
  const computedAriaPressed = ariaPressedProp ?? (active !== undefined ? active : undefined)
  const isActivePrimary = Boolean(active && size === "xs")
  const isActiveSubtle = Boolean(active && size === "sm")

  const sizeClass =
    size === "sm"
      ? "h-7 min-w-[28px] rounded-[var(--r-sm)] px-[7px] text-[12px] [&_svg:not([class*='size-'])]:size-3.5"
      : "h-6 min-w-[26px] rounded-full px-[6px] text-[12px] [&_svg:not([class*='size-'])]:size-[13px]"

  const toneClass = isActivePrimary
    ? "bg-primary text-white live:hover:opacity-92"
    : isActiveSubtle
      ? "bg-hover-2 text-ink ring-1 ring-line-strong"
      : variant === "ghost"
        ? "bg-transparent text-ink-2 live:hover:bg-hover live:hover:text-ink"
        : "bg-surface text-ink-2 [--hx-shadow:var(--shadow-btn)] live:hover:bg-hover live:hover:text-ink"

  const buttonEl = (
    <button
      ref={ref}
      type={type}
      data-slot="expandable-icon-button"
      data-variant={isActivePrimary ? "primary" : variant}
      data-size={size}
      data-active={active ? "true" : undefined}
      data-expanded={alwaysExpanded && !disabled ? "true" : undefined}
      aria-label={computedAriaLabel}
      aria-pressed={computedAriaPressed}
      aria-disabled={disabled || undefined}
      aria-busy={loading || undefined}
      onClick={guardInert(inert, onClick)}
      className={cn(
        "hx-expand-btn hx-press hx-focus inline-flex shrink-0 cursor-pointer select-none items-center justify-center whitespace-nowrap font-medium leading-none aria-disabled:cursor-not-allowed aria-disabled:opacity-45 aria-busy:cursor-default [&_svg]:pointer-events-none [&_svg]:shrink-0",
        sizeClass,
        toneClass,
        className,
      )}
      {...rest}
    >
      <span className="flex shrink-0 items-center justify-center">
        {loading ? <Spinner tone={isActivePrimary ? "solid" : "default"} /> : icon}
      </span>
      <span className="hx-expand-track" aria-hidden="true">
        <span className="hx-expand-label">
          <span>{label}</span>
          {shortcut && <ShortcutKbd binding={shortcut} className="ml-1" />}
          {badge && <span className="ml-1 opacity-60">·</span>}
        </span>
      </span>
      {badge && (
        <span
          data-slot="expandable-icon-count"
          className={cn(
            "ml-[3px] shrink-0 font-mono text-[10.5px] leading-none tabular-nums",
            isActivePrimary ? "text-white/90" : "text-ink-3",
          )}
        >
          {badge}
        </span>
      )}
    </button>
  )

  if (disabled && disabledReason) {
    return (
      <Tooltip>
        <TooltipTrigger asChild>{buttonEl}</TooltipTrigger>
        <TooltipContent side="bottom">{disabledReason}</TooltipContent>
      </Tooltip>
    )
  }

  return buttonEl
}

export { ExpandableIconButton }
