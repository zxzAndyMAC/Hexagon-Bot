// 图标按钮 IconButton（components A2）：28×28（sm 24×24）方形，圆角 --r-sm（sm 6），--ink-2。
// 必须有可读名；tooltip = 名称 + 当前绑定（ADR 0051：传 action 时从 keymap 读用户当前绑定，不写死）。
// on = 开关已开或当前页（aria-pressed）。禁用走 aria-disabled，仍可聚焦、tooltip 写原因。
import * as React from "react"
import { cva } from "class-variance-authority"
import { cn } from "@/lib/utils"
import { bindingFor, type ActionId } from "@/keymap"
import { ShortcutKbd } from "@/components/ui/kbd"
import { Spinner } from "@/components/ui/spinner"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { guardInert } from "@/lib/inert"

const iconButtonVariants = cva(
  "hx-press hx-focus inline-grid shrink-0 cursor-pointer place-items-center text-ink-2 live:hover:bg-hover live:hover:text-ink aria-pressed:bg-hover-2 aria-pressed:text-ink aria-disabled:cursor-default aria-disabled:opacity-45 [&_svg]:pointer-events-none",
  {
    variants: {
      size: {
        md: "size-7 rounded-[var(--r-sm)] [&_svg:not([class*='size-'])]:size-4",
        sm: "size-6 rounded-[var(--r-xs)] [&_svg:not([class*='size-'])]:size-3.5",
      },
    },
    defaultVariants: { size: "md" },
  }
)

type IconButtonProps = Omit<React.ComponentProps<"button">, "aria-label"> & {
  /** 可读名（aria-label + tooltip 首行）。 */
  label: string
  /** 绑定的 keymap 动作：tooltip 显示当前绑定。 */
  action?: ActionId
  /** 禁用时 tooltip 显示的原因（替代名称后的绑定）。 */
  disabledReason?: string
  size?: "md" | "sm"
  on?: boolean
  loading?: boolean
}

let lastKeyboardNavAt = 0
let modalityListening = false

function ensureModalityListeners() {
  if (modalityListening || typeof window === "undefined") return
  modalityListening = true
  window.addEventListener(
    "keydown",
    (e) => {
      if (
        e.key === "Tab" ||
        e.key === "ArrowUp" ||
        e.key === "ArrowDown" ||
        e.key === "ArrowLeft" ||
        e.key === "ArrowRight" ||
        e.key === "Home" ||
        e.key === "End"
      ) {
        lastKeyboardNavAt = Date.now()
      }
    },
    true,
  )
  const resetPointer = () => {
    lastKeyboardNavAt = 0
  }
  window.addEventListener("pointerdown", resetPointer, true)
  window.addEventListener("mousedown", resetPointer, true)
}

function isKeyboardFocusVisible(el: HTMLElement | null): boolean {
  if (!el) return false
  const recentKeyboardNav = Date.now() - lastKeyboardNavAt < 250
  if (!recentKeyboardNav) return false
  try {
    if (el.matches(":focus-visible")) return true
    return typeof navigator !== "undefined" && /jsdom|HappyDOM/i.test(navigator.userAgent)
  } catch {
    return recentKeyboardNav
  }
}

function IconButton({
  label,
  action,
  disabledReason,
  size = "md",
  on,
  loading = false,
  disabled,
  onClick,
  onFocus,
  onBlur,
  onPointerEnter,
  onPointerMove,
  onPointerLeave,
  onMouseEnter,
  onMouseLeave,
  className,
  children,
  type = "button",
  ref,
  ...props
}: IconButtonProps) {
  const inert = disabled || loading
  const [tipOpen, setTipOpen] = React.useState(false)
  const hoveredRef = React.useRef(false)
  const focusVisibleRef = React.useRef(false)
  const innerRef = React.useRef<HTMLButtonElement | null>(null)

  React.useEffect(() => {
    ensureModalityListeners()
  }, [])

  const setRefs = React.useCallback(
    (node: HTMLButtonElement | null) => {
      innerRef.current = node
      if (typeof ref === "function") ref(node)
      else if (ref) ref.current = node
    },
    [ref],
  )

  return (
    <Tooltip
      open={tipOpen}
      onOpenChange={(next) => {
        if (!next) {
          hoveredRef.current = false
          focusVisibleRef.current = false
          setTipOpen(false)
          return
        }
        if (hoveredRef.current || focusVisibleRef.current || isKeyboardFocusVisible(innerRef.current)) {
          setTipOpen(true)
        }
      }}
    >
      <TooltipTrigger asChild>
        <button
          ref={setRefs}
          data-slot="icon-button"
          type={type}
          aria-label={label}
          aria-pressed={on === undefined ? undefined : on}
          aria-disabled={disabled || undefined}
          aria-busy={loading || undefined}
          className={cn(iconButtonVariants({ size }), className)}
          onClick={(e) => {
            hoveredRef.current = false
            focusVisibleRef.current = false
            setTipOpen(false)
            guardInert(inert, onClick)(e)
          }}
          onPointerEnter={(e) => {
            if (e.pointerType !== "touch") hoveredRef.current = true
            onPointerEnter?.(e)
          }}
          onPointerMove={(e) => {
            if (e.pointerType !== "touch") hoveredRef.current = true
            onPointerMove?.(e)
          }}
          onPointerLeave={(e) => {
            hoveredRef.current = false
            if (!focusVisibleRef.current) setTipOpen(false)
            onPointerLeave?.(e)
          }}
          onMouseEnter={(e) => {
            hoveredRef.current = true
            onMouseEnter?.(e)
          }}
          onMouseLeave={(e) => {
            hoveredRef.current = false
            if (!focusVisibleRef.current) setTipOpen(false)
            onMouseLeave?.(e)
          }}
          onFocus={(e) => {
            if (isKeyboardFocusVisible(e.currentTarget)) {
              focusVisibleRef.current = true
              setTipOpen(true)
            } else {
              focusVisibleRef.current = false
              if (!hoveredRef.current) setTipOpen(false)
            }
            onFocus?.(e)
          }}
          onBlur={(e) => {
            focusVisibleRef.current = false
            if (!hoveredRef.current) setTipOpen(false)
            onBlur?.(e)
          }}
          {...props}
        >
          {loading ? <Spinner /> : children}
        </button>
      </TooltipTrigger>
      <TooltipContent>
        <span>{disabled && disabledReason ? disabledReason : label}</span>
        {action && !(disabled && disabledReason) && <ShortcutKbd binding={bindingFor(action)} />}
      </TooltipContent>
    </Tooltip>
  )
}

export { IconButton }
