// 模态 Dialog（components A17，查看类：图片放大等）。外壳：居中、圆角 16、--surface、--shadow-overlay，
// 遮罩 --scrim（z 15）、模态 z 30，打开时 jumpin（foundations §6）。
// 打开期间在捕获阶段拦掉背景裁决快捷键（modalDecisionGuard，与旧原生 dialog 共用同一张动作表）；
// 焦点困在模态内由 Radix 负责。busy（提交中）时 Esc 与点遮罩都不关。
import * as React from "react"
import { Dialog as DialogPrimitive } from "radix-ui"
import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "@/lib/utils"
import { blockBackgroundDecision } from "@/modalDecisionGuard"
import { guardBusy } from "@/lib/inert"
import { InModalLayer } from "@/components/ui/layer"
import { modalClass, overlayClass } from "@/components/ui/dialogStyles"

const Dialog = DialogPrimitive.Root
const DialogTrigger = DialogPrimitive.Trigger

function DialogClose(props: React.ComponentProps<typeof DialogPrimitive.Close>) {
  return <DialogPrimitive.Close data-dialog-close="true" {...props} />
}

const DIALOG_FOCUSABLE_SELECTOR = [
  'input:not([disabled]):not([type="hidden"])',
  'textarea:not([disabled])',
  '[role="tab"]:not([aria-disabled="true"])',
  '[role="radio"]:not([aria-disabled="true"])',
  'button:not([disabled]):not([aria-disabled="true"])',
  'a[href]',
  '[tabindex]:not([tabindex="-1"])',
].join(', ')

function isDialogCloseControl(el: HTMLElement): boolean {
  if (el.hasAttribute('data-dialog-close') || el.closest('[data-dialog-close]')) return true
  if (el.getAttribute('data-slot') === 'icon-button' && el.closest('[data-slot="dialog-header"]')) {
    return true
  }
  return false
}

function focusInitialDialogTarget(contentEl: HTMLElement | null): void {
  if (!contentEl) return
  const candidates = Array.from(contentEl.querySelectorAll<HTMLElement>(DIALOG_FOCUSABLE_SELECTOR)).filter(
    (el) =>
      !isDialogCloseControl(el) &&
      el.tabIndex >= 0 &&
      !el.hidden &&
      !el.closest('[hidden], [inert], [aria-hidden="true"]'),
  )
  const bodyCandidate = candidates.find((el) => !el.closest('[data-slot="dialog-header"]'))
  const target = bodyCandidate ?? candidates[0] ?? contentEl
  target.focus({ preventScroll: true })
}

// W5/I03 golden journey: a closed command palette kept its wrapper mounted
// and silently intercepted every workbench approval. Bind to portal content;
// each nested dialog owns its listener until its own content unmounts.
function GuardedModalLayer({ children }: { children: React.ReactNode }) {
  React.useLayoutEffect(() => {
    const guard = (e: KeyboardEvent) => { blockBackgroundDecision(e) }
    window.addEventListener("keydown", guard, true)
    return () => window.removeEventListener("keydown", guard, true)
  }, [])
  return <InModalLayer>{children}</InModalLayer>
}

function isInsideFloatingMenu(e: Event & { detail?: { originalEvent?: Event } }): boolean {
  const raw = (e.detail?.originalEvent?.target ?? e.target) as Element | null
  return Boolean(
    raw &&
      typeof raw.closest === 'function' &&
      raw.closest('[data-slot="styled-select-menu"], [data-route-cascader-portal="true"]'),
  )
}

function DialogContent({
  className,
  busy = false,
  container,
  children,
  tabIndex,
  onOpenAutoFocus,
  onEscapeKeyDown,
  onPointerDownOutside,
  onInteractOutside,
  ...props
}: React.ComponentProps<typeof DialogPrimitive.Content> & {
  busy?: boolean
  /** Portal 挂载点（默认 body）；标本页把模态钉在格子里做静态比对时用。 */
  container?: HTMLElement | null
}) {
  const guardedPointerDownOutside = guardBusy(busy, onPointerDownOutside)
  const guardedInteractOutside = guardBusy(busy, onInteractOutside)

  return (
    <DialogPrimitive.Portal container={container}>
      <DialogPrimitive.Overlay data-slot="dialog-overlay" className={overlayClass} />
      <DialogPrimitive.Content
        data-slot="dialog-content"
        tabIndex={tabIndex ?? -1}
        aria-busy={busy || undefined}
        className={cn(modalClass, className)}
        onOpenAutoFocus={(e) => {
          onOpenAutoFocus?.(e)
          if (e.defaultPrevented) return
          e.preventDefault()
          focusInitialDialogTarget(e.currentTarget as HTMLElement | null)
        }}
        onEscapeKeyDown={guardBusy(busy, onEscapeKeyDown)}
        onPointerDownOutside={(e) => {
          if (isInsideFloatingMenu(e as Event & { detail?: { originalEvent?: Event } })) {
            e.preventDefault()
            return
          }
          guardedPointerDownOutside?.(e)
        }}
        onInteractOutside={(e) => {
          if (isInsideFloatingMenu(e as Event & { detail?: { originalEvent?: Event } })) {
            e.preventDefault()
            return
          }
          guardedInteractOutside?.(e)
        }}
        {...props}
      >
        <GuardedModalLayer>{children}</GuardedModalLayer>
      </DialogPrimitive.Content>
    </DialogPrimitive.Portal>
  )
}

/** 头部 28 图标块（ic 变体，decisions#dock 同形）。 */
const dialogIconVariants = cva("grid size-7 shrink-0 place-items-center rounded-[8px] [&_svg]:size-4", {
  variants: {
    tone: {
      warn: "bg-orange-tint text-orange",
      err: "bg-red-tint text-red",
      flag: "bg-inset text-ink-2",
      info: "bg-accent-tint text-accent-ink",
      ok: "bg-green-tint text-green",
      mute: "bg-canvas text-ink-2",
    },
  },
  defaultVariants: { tone: "mute" },
})

function DialogIcon({ className, tone, ...props }: React.ComponentProps<"span"> & VariantProps<typeof dialogIconVariants>) {
  return <span data-slot="dialog-icon" aria-hidden className={cn(dialogIconVariants({ tone }), className)} {...props} />
}

function DialogHeader({ className, ...props }: React.ComponentProps<"div">) {
  return <div data-slot="dialog-header" className={cn("flex items-center gap-2.5", className)} {...props} />
}

/** 标题 15/600。 */
function DialogTitle({ className, ...props }: React.ComponentProps<typeof DialogPrimitive.Title>) {
  return <DialogPrimitive.Title data-slot="dialog-title" className={cn("text-[15px] font-semibold", className)} {...props} />
}

/** 正文 13 --ink-2。 */
function DialogDescription({ className, ...props }: React.ComponentProps<typeof DialogPrimitive.Description>) {
  return <DialogPrimitive.Description data-slot="dialog-description" className={cn("text-[13px] text-ink-2", className)} {...props} />
}

/** 底栏上方 role=alert 红字写原因，模态不关。 */
function DialogError({ className, ...props }: React.ComponentProps<"div">) {
  return <div data-slot="dialog-error" role="alert" className={cn("text-[12.5px] text-red-ink", className)} {...props} />
}

/** 底栏右对齐「取消 Esc」+ 主按钮。 */
function DialogFooter({ className, ...props }: React.ComponentProps<"div">) {
  return <div data-slot="dialog-footer" className={cn("mt-1 flex items-center justify-end gap-2", className)} {...props} />
}

export {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogError,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
  DialogTrigger,
  GuardedModalLayer,
}
