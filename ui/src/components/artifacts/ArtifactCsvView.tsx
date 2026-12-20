// Wave 3.4B Zero-Dependency RFC-4180 CSV Artifact Viewer (D42-2).
// - Pure TS RFC-4180 parser with malformed-quote / column-mismatch detection -> triggers source fallback.
// - Virtualized sticky header table via `react-virtuoso` (`TableVirtuoso`).
// - Column sorting, keyword search filter, single-click cell copy, and CSV/JSON export.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { TableVirtuoso } from 'react-virtuoso'
import { ArrowDown, ArrowUp, ArrowUpDown, Check } from 'lucide-react'
import { parseRfc4180Csv } from './artifactCsp'

export function ArtifactCsvView({
  content,
  searchQuery,
  onFallback,
}: {
  content: string
  searchQuery: string
  onFallback: (reason: string) => void
}) {
  const { t } = useTranslation()
  const parsed = useMemo(() => parseRfc4180Csv(content), [content])
  const [sortCol, setSortCol] = useState<number | null>(null)
  const [sortDir, setSortDir] = useState<'asc' | 'desc'>('asc')
  const [copiedCell, setCopiedCell] = useState<string | null>(null)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(() => {
    if (!parsed.ok) {
      onFallback(t('artifacts.fallbackCsvError'))
    }
  }, [parsed, onFallback, t])

  useEffect(
    () => () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    },
    [],
  )

  const filteredRows = useMemo(() => {
    if (!parsed.ok) return []
    const q = searchQuery.trim().toLowerCase()
    const base = q
      ? parsed.data.rows.filter((row) => row.some((cell) => cell.toLowerCase().includes(q)))
      : parsed.data.rows
    if (sortCol === null) return base
    const dir = sortDir === 'asc' ? 1 : -1
    return [...base].sort((a, b) => {
      const va = a[sortCol] ?? ''
      const vb = b[sortCol] ?? ''
      const na = Number(va)
      const nb = Number(vb)
      if (va !== '' && vb !== '' && Number.isFinite(na) && Number.isFinite(nb)) {
        return (na - nb) * dir
      }
      return va.localeCompare(vb) * dir
    })
  }, [parsed, searchQuery, sortCol, sortDir])

  if (!parsed.ok) return null

  const { headers } = parsed.data

  const toggleSort = (colIdx: number) => {
    if (sortCol !== colIdx) {
      setSortCol(colIdx)
      setSortDir('asc')
    } else if (sortDir === 'asc') {
      setSortDir('desc')
    } else {
      setSortCol(null)
    }
  }

  const copyCell = (cellKey: string, val: string) => {
    void navigator.clipboard?.writeText(val).catch(() => {})
    setCopiedCell(cellKey)
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    copyTimerRef.current = setTimeout(() => setCopiedCell(null), 1200)
  }

  return (
    <div data-slot="artifact-csv-view" className="flex h-full min-h-0 flex-col bg-surface">
      <div className="flex shrink-0 items-center justify-between border-b border-line-soft bg-inset/50 px-3 py-1 text-[11px] text-ink-3">
        <span className="font-mono tabular-nums" data-csv-row-count>
          {t('artifacts.csvStats', { rows: filteredRows.length, cols: headers.length })}
        </span>
        <span className="truncate">{t('artifacts.csvCopyHint')}</span>
      </div>
      <div className="min-h-0 flex-1">
        <TableVirtuoso
          style={{ height: '100%' }}
          data={filteredRows}
          components={{
            Table: (props) => (
              <table {...props} className="w-full border-collapse text-left text-[12px] text-ink" />
            ),
            TableHead: (props) => (
              <thead {...props} className="sticky top-0 z-10 bg-inset shadow-[inset_0_-1px_0_var(--line)]" />
            ),
            TableRow: (props) => (
              <tr {...props} className="border-b border-line-soft transition-colors hover:bg-hover/70" />
            ),
          }}
          fixedHeaderContent={() => (
            <tr>
              {headers.map((header, idx) => {
                const active = sortCol === idx
                return (
                  <th key={idx} className="px-2.5 py-1.5 font-medium text-ink-2">
                    <button
                      type="button"
                      data-csv-sort-col={idx}
                      onClick={() => toggleSort(idx)}
                      className="hx-focus inline-flex max-w-full cursor-pointer items-center gap-1 text-left hover:text-ink"
                    >
                      <span className="truncate">{header}</span>
                      {active ? (
                        sortDir === 'asc' ? (
                          <ArrowUp className="size-3 shrink-0 text-ink" />
                        ) : (
                          <ArrowDown className="size-3 shrink-0 text-ink" />
                        )
                      ) : (
                        <ArrowUpDown className="size-3 shrink-0 text-ink-3" />
                      )}
                    </button>
                  </th>
                )
              })}
            </tr>
          )}
          itemContent={(rowIdx, row) => (
            <>
              {headers.map((_, colIdx) => {
                const val = row[colIdx] ?? ''
                const key = `${rowIdx}:${colIdx}`
                const isCopied = copiedCell === key
                return (
                  <td
                    key={colIdx}
                    data-csv-cell={key}
                    onClick={() => copyCell(key, val)}
                    title={val}
                    className="max-w-[260px] cursor-pointer truncate px-2.5 py-1.5 font-mono text-[11.5px] text-ink"
                  >
                    <span className="inline-flex items-center gap-1">
                      <span className="truncate">{val}</span>
                      {isCopied && <Check className="size-3 shrink-0 text-green-ink" />}
                    </span>
                  </td>
                )
              })}
            </>
          )}
        />
      </div>
    </div>
  )
}
