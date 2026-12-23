// Toast（components A18，feedback#toast）。shadcn Sonner 改写为项目形制：
// 38 高胶囊、--tooltip-bg / --tooltip-fg、13px、--shadow-lg；前置 16 图标（circleCheck 绿 / undo / circleX 红）；
// 至多一个文字动作。浮在右上角顶栏下方（Plan B1），约 3.5s，支持手动 × 关闭与 store 墙钟硬 TTL，不抢焦点。
// 错误行 role="alert"（A18 错误态）；其余 role="status"（容器本身 aria-live=polite）。
// 未用 shadcn 生成件的 next-themes：主题由 html[data-theme] 的 CSS 变量决定，Sonner 只当计时与堆叠容器（unstyled）。
import { Toaster as Sonner, type ToasterProps } from "sonner"
import { cn } from "@/lib/utils"
import { Icon } from "@/components/Icon"

/** Plan B1 顶右浮层默认顶距/右距（避开顶部标题栏；CUA 状态胶囊可见时下移至 TOAST_CUA_TOP_OFFSET 或胶囊底边+8）。 */
export const TOAST_TOP_OFFSET = 56
export const TOAST_CUA_TOP_OFFSET = 108
export const TOAST_RIGHT_OFFSET = 16
export const TOAST_DURATION_MS = 3500

const DEFAULT_TOAST_OFFSET = { top: TOAST_TOP_OFFSET, right: TOAST_RIGHT_OFFSET } as const

function Toaster(props: ToasterProps) {
  return (
    <Sonner
      position="top-right"
      offset={DEFAULT_TOAST_OFFSET}
      mobileOffset={DEFAULT_TOAST_OFFSET}
      duration={TOAST_DURATION_MS}
      gap={8}
      visibleToasts={2}
      // 同时出现的几条都读得到（feedback#toast 竖排），不折叠成一摞
      expand
      toastOptions={{ unstyled: true, className: "flex w-full justify-end" }}
      {...props}
    />
  )
}

export type ToastTone = "info" | "ok" | "err"

/** 胶囊本体：给 toast.custom 渲染，也给静态比对用。 */
function ToastPill({ tone, icon, text, code, action, onAction, onDismiss, dismissLabel, className }: {
  tone: ToastTone
  icon?: "undo"
  text: string
  code?: string
  action?: string
  onAction?: () => void
  onDismiss?: () => void
  dismissLabel?: string
  className?: string
}) {
  const glyph = icon === "undo"
    ? <Icon name="undo" size={16} />
    : tone === "ok" ? <Icon name="circle-check" size={16} className="text-green" />
    : tone === "err" ? <Icon name="circle-x" size={16} className="text-red" />
    : null
  // 2026-10-26 负责人反馈「多行错误 toast 左右圆角太夸张」：原 rounded-full 在多行时两侧变成半圆。
  // 圆角取最小高 38 的一半（foundations §3 组件常量 19px）：单行仍是完整胶囊，多行只留 19px 角。
  // 被否决：换 --r-card / --r-panel——单行 toast 会丢掉胶囊外形（feedback#toast 原型）。
  return (
    <div
      data-slot="toast"
      data-tone={tone}
      data-toast-code={code}
      role={tone === "err" ? "alert" : "status"}
      className={cn(
        "pointer-events-auto inline-flex min-h-[38px] max-w-[min(560px,80vw)] animate-hx-jumpin items-center gap-2 rounded-[19px] bg-tooltip py-2 pr-3.5 pl-3 text-[13px] leading-[18px] text-tooltip-fg shadow-[var(--shadow-lg)]",
        className,
      )}
    >
      {glyph && <span className="flex shrink-0">{glyph}</span>}
      <span className="min-w-0 whitespace-pre-line">{text}</span>
      {action && (
        <button
          type="button"
          data-toast-action
          className={cn(
            "hx-focus ml-3 shrink-0 cursor-pointer rounded-[var(--r-xs)] text-[12px] live:hover:underline",
            // 撤销类的「撤回」是补救本身，用 --accent-ink；其余动作 60% 透明（feedback#toast）
            icon === "undo" ? "text-accent-ink" : "opacity-60 live:hover:opacity-100",
          )}
          onClick={onAction}
        >
          {action}
        </button>
      )}
      {onDismiss && (
        <button
          type="button"
          data-toast-close
          aria-label={dismissLabel ?? "Close"}
          onClick={onDismiss}
          className="hx-focus -mr-1 ml-1 inline-flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded-full text-tooltip-fg opacity-60 transition-opacity live:hover:opacity-100"
        >
          <Icon name="close" size={14} />
        </button>
      )}
    </div>
  )
}

export { Toaster, ToastPill }
