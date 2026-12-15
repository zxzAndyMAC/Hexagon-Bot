// P1-2 + §1.2 Collapsible Read / Grep Exploration Group (D37 neutral, zero green wash).
// Groups consecutive read-only `read_chip` tool receipts into a single collapsible row:
// - Running: `[12px neutral spinner] 正在探索仓库 · 已读取 N 个文件 ▾` with `.hx-thinking-shimmer`
// - Done:    `[Check text-ink-3] 已探索 N 个文件 ▾`
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, ChevronRight } from 'lucide-react'
import type { ToolReceiptSummary } from '@hexagon/protocol-ts'
import { CodeChip } from '@/components/ui/code-chip'

const COUNT_RECEIPT_RE = /^(\d+)\s+words?\s*·\s*(\d+)\s+characters?$/i

export function formatReadChipSummary(
  receipt: ToolReceiptSummary,
  t: (key: string, opts?: Record<string, unknown>) => string,
): string {
  // W2-QA-FIX-UI (A2c): localize singular/plural counts ONLY on structured `count` tool read chips;
  // never mutate user messages or assistant prose (D19).
  if (receipt.tool_name === 'count') {
    const match = COUNT_RECEIPT_RE.exec(receipt.summary.trim())
    if (match) {
      const words = Number(match[1])
      const chars = Number(match[2])
      const wordLabel =
        words === 1
          ? t('chat.countWordOne', { count: words })
          : t('chat.countWordOther', { count: words })
      const charLabel =
        chars === 1
          ? t('chat.countCharOne', { count: chars })
          : t('chat.countCharOther', { count: chars })
      return `${wordLabel} · ${charLabel}`
    }
  }
  return receipt.summary
}

export function ReadExplorationGroup({
  receipts,
  onOpenFile,
}: {
  receipts: ToolReceiptSummary[]
  onOpenFile?: (path: string, line?: number) => void
}) {
  const { t } = useTranslation()
  const [expanded, setExpanded] = useState(false)

  if (receipts.length === 0) return null

  const isRunning = receipts.some((r) => r.status === 'running')
  const count = receipts.length
  const label = isRunning
    ? count === 1
      ? t('chat.exploringFilesRunningOne', { count })
      : t('chat.exploringFilesRunning', { count })
    : count === 1
      ? t('chat.exploredFilesCountOne', { count })
      : t('chat.exploredFilesCount', { count })

  return (
    <div data-slot="read-exploration-group" data-tier="read_chip" className="flex flex-col gap-1">
      <button
        type="button"
        aria-expanded={expanded}
        data-read-group-toggle
        onClick={() => setExpanded((v) => !v)}
        className="hx-focus inline-flex h-[26px] w-fit cursor-pointer items-center gap-1.5 rounded-[var(--r-xs)] bg-inset px-2 text-[12px] font-medium text-ink-2 ring-1 ring-line-soft transition-colors hover:bg-hover hover:text-ink"
      >
        {isRunning ? (
          <span
            aria-hidden="true"
            className="size-3 shrink-0 animate-[hx-spin_0.8s_linear_infinite] rounded-full border-[1.5px] border-line-strong border-t-ink"
          />
        ) : (
          <Check className="size-3 shrink-0 text-ink-3" aria-hidden="true" />
        )}
        <span className={isRunning ? 'hx-thinking-shimmer' : 'text-ink-2'}>{label}</span>
        <ChevronRight
          className={`size-3 shrink-0 text-ink-3 transition-transform duration-150 ease-[var(--ease)] ${
            expanded ? 'rotate-90' : ''
          }`}
          aria-hidden="true"
        />
      </button>

      {expanded && (
        <div
          data-read-group-items
          className="ml-2 flex flex-wrap items-center gap-1.5 border-l-2 border-l-[var(--line-soft)] py-1 pl-2.5"
        >
          {receipts.map((r) =>
            r.affected_target && onOpenFile ? (
              <button
                key={r.call_id}
                type="button"
                onClick={() => onOpenFile(r.affected_target!)}
                className="hx-focus cursor-pointer rounded-[var(--r-xs)]"
              >
                <CodeChip file>{`${r.tool_name} · ${formatReadChipSummary(r, t)}`}</CodeChip>
              </button>
            ) : (
              <CodeChip key={r.call_id} file={Boolean(r.affected_target)}>
                {`${r.tool_name} · ${formatReadChipSummary(r, t)}`}
              </CodeChip>
            ),
          )}
        </div>
      )}
    </div>
  )
}
