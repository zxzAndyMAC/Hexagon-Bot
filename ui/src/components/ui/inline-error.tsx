// 行内错误 InlineError（components C5，feedback#errors / feedback#loading；W1-UX-POLISH P0-5）。
// 块形：--red-tint 底圆角 10 padding 10 12；行形：无底，居中一行「<什么>失败 · 重试」。
// P0-5 演进：正面仅展示人话说明 + 恢复动作按钮；原始 error.code 与诊断元信息收入可展开
// 「技术详情 ▾」（Radix Collapsible）并附一键复制按钮，零术语噪音。role="alert"。
import { useEffect, useRef, useState, type ReactNode } from "react"
import { useTranslation } from "react-i18next"
import { cn } from "@/lib/utils"
import { Icon } from "@/components/Icon"
import { Button } from "@/components/ui/button"
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible"

function InlineError({
  title,
  code,
  meta,
  details,
  desc,
  actions,
  onRetry,
  retryLabel,
  retryTitle,
  retrying,
  variant = "block",
  className,
  ...rest
}: {
  title: ReactNode
  code?: string
  meta?: ReactNode
  details?: string | null
  desc?: ReactNode
  /** 补救按钮（只给有对应补救页面的）。 */
  actions?: ReactNode
  /** 临时性错误的「重试」。 */
  onRetry?: () => void
  retryLabel?: string
  /** 重试按钮 tooltip（带当前键位绑定）。 */
  retryTitle?: string
  retrying?: boolean
  variant?: "block" | "row"
  className?: string
} & Record<`data-${string}`, string | boolean | undefined>) {
  const { t } = useTranslation()
  const [detailsOpen, setDetailsOpen] = useState(false)
  const [copied, setCopied] = useState(false)
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(
    () => () => {
      if (timerRef.current) clearTimeout(timerRef.current)
    },
    [],
  )

  const retry =
    onRetry && retryLabel ? (
      <Button size="xs" title={retryTitle} loading={retrying} onClick={onRetry}>
        {retryLabel}
      </Button>
    ) : null

  if (variant === "row") {
    return (
      // 行形同时间线系统行（feedback#errors「更早的内容加载失败 · 重试」）：两侧 --line 细线
      <div
        role="alert"
        data-slot="inline-error"
        data-variant="row"
        className={cn(
          "flex items-center gap-3 py-2 text-[12.5px] text-ink-3 before:h-px before:flex-1 before:bg-line after:h-px after:flex-1 after:bg-line",
          className,
        )}
        {...rest}
      >
        <span>
          {title}
          {onRetry && retryLabel && (
            <>
              {" · "}
              <button
                type="button"
                title={retryTitle}
                className="hx-focus cursor-pointer rounded-[var(--r-xs)] text-accent-ink live:hover:underline disabled:cursor-default"
                disabled={retrying}
                aria-busy={retrying || undefined}
                onClick={onRetry}
              >
                {retryLabel}
              </button>
            </>
          )}
        </span>
      </div>
    )
  }

  const hasTechnicalDetails = Boolean(code || meta || details)
  const copyPayload = [
    code ? `code: ${code}` : null,
    typeof meta === "string" || typeof meta === "number" ? `meta: ${String(meta)}` : null,
    details ? `details: ${details}` : null,
  ]
    .filter(Boolean)
    .join("\n")

  const handleCopyDetails = () => {
    if (!copyPayload) return
    void navigator.clipboard?.writeText(copyPayload).catch(() => {})
    setCopied(true)
    if (timerRef.current) clearTimeout(timerRef.current)
    timerRef.current = setTimeout(() => setCopied(false), 1800)
  }

  const footer = Boolean(desc)

  return (
    <div
      role="alert"
      data-slot="inline-error"
      data-variant="block"
      className={cn("rounded-[var(--r-card)] bg-red-tint px-3 py-2.5", className)}
      {...rest}
    >
      <div className="flex flex-wrap items-center gap-2">
        <Icon name="circle-x" size={16} className="shrink-0 text-red" />
        <b className="min-w-0 flex-1 text-[13px] font-medium text-ink">{title}</b>
        {!footer && actions}
        {!footer && retry}
      </div>
      {desc && <p className="mt-1 text-[12.5px] text-ink-2">{desc}</p>}
      {footer && (actions || retry) && (
        <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
          {actions}
          {retry && (
            <>
              <span className="flex-1" />
              {retry}
            </>
          )}
        </div>
      )}
      {hasTechnicalDetails && (
        <Collapsible open={detailsOpen} onOpenChange={setDetailsOpen} className="mt-2">
          <CollapsibleTrigger asChild>
            <button
              type="button"
              data-inline-error-details-trigger
              aria-expanded={detailsOpen}
              className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] text-[11.5px] text-ink-3 hover:text-ink"
            >
              <span>{t("common.technicalDetails")}</span>
              <Icon name={detailsOpen ? "chevron-up" : "chevron-down"} size={12} />
            </button>
          </CollapsibleTrigger>
          <CollapsibleContent>
            <div
              data-inline-error-details
              className="mt-1.5 flex items-start justify-between gap-2 rounded-[var(--r-sm)] bg-surface/80 px-2.5 py-2 font-mono text-[11.5px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line)]"
            >
              <div className="flex min-w-0 flex-1 flex-col gap-0.5 break-all">
                {code && (
                  <div data-inline-error-code>
                    <span className="text-ink-3">{t("common.errorCodeLabel")}: </span>
                    <span className="text-ink">{code}</span>
                  </div>
                )}
                {meta && <div>{meta}</div>}
                {details && <div className="whitespace-pre-wrap text-ink-3">{details}</div>}
              </div>
              {copyPayload && (
                <button
                  type="button"
                  data-inline-error-copy
                  onClick={handleCopyDetails}
                  className="hx-focus inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-[var(--r-xs)] px-1.5 py-0.5 text-[11px] text-ink-2 hover:bg-hover hover:text-ink"
                >
                  <Icon name={copied ? "check" : "copy"} size={11} />
                  <span>{copied ? t("common.copied") : t("common.copy")}</span>
                </button>
              )}
            </div>
          </CollapsibleContent>
        </Collapsible>
      )}
    </div>
  )
}

export { InlineError }
