// P0-5 Unblinded Browser Diagnostics Panel (<= 450L; INV-ADE-14, INV-ADE-15):
// - 3 clean diagnostic sections (plain escaped React text, 0 dangerouslySetInnerHTML):
//   1) Console (preserving React `key` warnings and `Unexpected token`)
//   2) Exceptions (`Runtime.exceptionThrown` with fail-closed workspace-relative `path:line` -> IDE jump)
//   3) Network (sanitized `scheme://host[:port]/path?param=[REDACTED]` + 4xx/5xx token highlight)
// - "Attach Diagnostics to Chat Draft" button inserts bounded untrusted context ONLY into composer draft:
//   STRICTLY 0 sendMessage calls, 0 tool invocations, 0 auto-approvals (INV-ADE-15).
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type {
  BrowserConsoleEntry,
  BrowserDiagnosticsSnapshot,
} from '@hexagon/protocol-ts'
import { isNetworkErrorEntry, resolveSafeExceptionFramePath } from '@/stores/adeP0Slice'
import { Icon } from '@/components/Icon'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dot } from '@/components/ui/dot'
import { ExpandableIconButton } from '@/components/ui/expandable-icon-button'
import { IconButton } from '@/components/ui/icon-button'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'

const MAX_ATTACHED_DIAGNOSTIC_CHARS = 3_600

export interface ParsedExceptionFrame {
  message: string
  rawLocation: string | null
  safePath: string | null
  line: number | null
  column: number | null
}

/**
 * Parses a `Runtime.exceptionThrown` diagnostic string formatted as
 * `<Error>: <message> at <file>:<line>[:<col>]` and fail-closed validates `<file>`
 * as a workspace-relative path before allowing IDE jump.
 */
function parseExceptionFrame(text: string): ParsedExceptionFrame {
  const match = text.match(/^([\s\S]*?)\s+at\s+([^\s]+?):(\d{1,7})(?::(\d{1,6}))?\s*$/)
  if (!match) {
    return { message: text, rawLocation: null, safePath: null, line: null, column: null }
  }
  const message = match[1].trim() || text
  const rawFile = match[2]
  const line = Number(match[3])
  const column = match[4] ? Number(match[4]) : null
  const rawLocation = column != null ? `${rawFile}:${line}:${column}` : `${rawFile}:${line}`
  const safePath =
    Number.isInteger(line) && line >= 1 ? resolveSafeExceptionFramePath(rawFile) : null
  return {
    message,
    rawLocation,
    safePath,
    line: safePath ? line : null,
    column: safePath ? column : null,
  }
}

function formatDiagnosticsDraftPayload(
  diagnostics: BrowserDiagnosticsSnapshot,
  headerLabel: string,
): string {
  const lines: string[] = [headerLabel]
  const exceptions = diagnostics.console.filter((c) => c.category === 'exception')
  const consoleItems = diagnostics.console.filter((c) => c.category !== 'exception')

  if (exceptions.length > 0) {
    lines.push('Exceptions:')
    for (const ex of exceptions.slice(-6)) {
      lines.push(`- ${ex.text}`)
    }
  }
  if (consoleItems.length > 0) {
    lines.push('Console:')
    for (const c of consoleItems.slice(-8)) {
      lines.push(`- [${c.level}] ${c.text}`)
    }
  }
  if (diagnostics.network.length > 0) {
    const failedFirst = [
      ...diagnostics.network.filter(isNetworkErrorEntry),
      ...diagnostics.network.filter((n) => !isNetworkErrorEntry(n)),
    ]
    lines.push('Network:')
    for (const n of failedFirst.slice(0, 8)) {
      const statusText = n.status != null ? String(n.status) : (n.failed_error ?? 'ERR')
      lines.push(`- ${n.method} ${n.origin} (${statusText})`)
    }
  }

  const joined = lines.join('\n')
  return joined.length > MAX_ATTACHED_DIAGNOSTIC_CHARS
    ? `${joined.slice(0, MAX_ATTACHED_DIAGNOSTIC_CHARS - 1)}…`
    : joined
}

export interface BrowserDiagnosticsElementItem {
  id: string
  label: string
  selector: string
  domSnippet: string
}

export interface BrowserDiagnosticsPanelProps {
  diagnostics: BrowserDiagnosticsSnapshot | null
  isReady: boolean
  canOpenWorkspaceFile: boolean
  elements: BrowserDiagnosticsElementItem[]
  onRefresh: () => void
  onClose: () => void
  onOpenFileInIde?: (relPath: string, line?: number) => void
  onAttachEntryToDraft: (summary: string, selector: string, snippet: string) => void
  onAttachDiagnosticsToDraft: (formattedDraftBlock: string) => void
}

type DiagTab = 'all' | 'console' | 'exceptions' | 'network' | 'elements'

export function BrowserDiagnosticsPanel({
  diagnostics,
  isReady,
  canOpenWorkspaceFile,
  elements,
  onRefresh,
  onClose,
  onOpenFileInIde,
  onAttachEntryToDraft,
  onAttachDiagnosticsToDraft,
}: BrowserDiagnosticsPanelProps) {
  const { t } = useTranslation()
  const [tab, setTab] = useState<DiagTab>('all')

  const { consoleEntries, exceptionEntries, networkEntries } = useMemo(() => {
    const allConsole = diagnostics?.console ?? []
    const exceptions: BrowserConsoleEntry[] = []
    const regularConsole: BrowserConsoleEntry[] = []
    for (const entry of allConsole) {
      if (entry.category === 'exception') exceptions.push(entry)
      else regularConsole.push(entry)
    }
    return {
      consoleEntries: regularConsole,
      exceptionEntries: exceptions,
      networkEntries: diagnostics?.network ?? [],
    }
  }, [diagnostics])

  const totalDiagCount = consoleEntries.length + exceptionEntries.length + networkEntries.length
  const failedNetworkCount = networkEntries.filter(isNetworkErrorEntry).length

  const handleAttachAllToDraft = () => {
    if (!diagnostics || totalDiagCount === 0) return
    const payload = formatDiagnosticsDraftPayload(diagnostics, t('browser.diagnosticsDraftHeader'))
    onAttachDiagnosticsToDraft(payload)
  }

  const showConsole = tab === 'all' || tab === 'console'
  const showExceptions = tab === 'all' || tab === 'exceptions'
  const showNetwork = tab === 'all' || tab === 'network'
  const showElements = tab === 'elements'

  return (
    <div
      data-slot="browser-devtools"
      className="flex min-h-[200px] max-h-[48%] shrink-0 flex-col border-t border-line bg-surface"
    >
      {/* Diagnostics Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-1.5 border-b border-line-soft px-3 py-1.5">
        <Segmented
          value={tab}
          onValueChange={(v) => setTab(v as DiagTab)}
          aria-label={t('browser.devtools')}
        >
          <SegmentedItem value="all" data-diag-tab="all">
            {t('common.all')}
          </SegmentedItem>
          <SegmentedItem value="console" data-diag-tab="console">
            {t('browser.devtoolsConsole')} ({consoleEntries.length})
          </SegmentedItem>
          <SegmentedItem value="exceptions" data-diag-tab="exceptions">
            {t('browser.devtoolsExceptions')} ({exceptionEntries.length})
          </SegmentedItem>
          <SegmentedItem value="network" data-diag-tab="network">
            {t('browser.devtoolsNetwork')} ({networkEntries.length})
          </SegmentedItem>
          <SegmentedItem value="elements" data-diag-tab="elements">
            {t('browser.devtoolsElements')}
          </SegmentedItem>
        </Segmented>

        <div className="flex items-center gap-1">
          <ExpandableIconButton
            size="xs"
            variant="default"
            disabled={totalDiagCount === 0}
            label={t('browser.attachDiagnosticsToDraft')}
            icon={<Icon name="clip" size={12} />}
            data-browser-attach-diagnostics-btn
            onClick={handleAttachAllToDraft}
          />
          <IconButton label={t('common.refresh')} size="sm" disabled={!isReady} onClick={onRefresh}>
            <Icon name="refresh" size={13} />
          </IconButton>
          <IconButton label={t('common.close')} size="sm" onClick={onClose}>
            <Icon name="close" size={14} />
          </IconButton>
        </div>
      </div>

      {/* Diagnostic Sections Body */}
      <div className="flex flex-1 flex-col gap-3 overflow-auto p-2.5 font-mono text-[12px]">
        {/* Section 1: Console (unblinded; preserves React key warnings & Unexpected token) */}
        {showConsole && (
          <section data-slot="browser-diag-console" className="flex flex-col gap-1.5">
            {tab === 'all' && (
              <div className="flex items-center justify-between font-sans text-[11px] font-medium text-ink-3">
                <span>{t('browser.devtoolsConsole')}</span>
                <span className="font-mono tabular-nums">{consoleEntries.length}</span>
              </div>
            )}
            {consoleEntries.length === 0 ? (
              <div className="py-2 text-center font-sans text-[11.5px] text-ink-3">
                {t('browser.diagnosticsEmpty')}
              </div>
            ) : (
              consoleEntries.map((entry, idx) => {
                const rowId = `c${idx + 1}`
                const isErr = entry.level === 'error'
                const isWarn = entry.level === 'warn' || entry.level === 'warning'
                return (
                  <div
                    key={`${rowId}-${entry.timestamp_ms}`}
                    data-console-entry={rowId}
                    className="flex items-start justify-between gap-2 rounded-[var(--r-xs)] bg-inset px-2.5 py-2"
                  >
                    <div className="min-w-0 flex-1 break-words">
                      <span className={isErr ? 'text-red-ink' : isWarn ? 'text-orange-ink' : 'text-ink'}>
                        [{entry.level}] {entry.text}
                      </span>
                    </div>
                    <Button
                      size="xs"
                      data-devtools-send={rowId}
                      onClick={() => onAttachEntryToDraft(entry.text, 'console', entry.text)}
                    >
                      {t('browser.sendToAgent')}
                    </Button>
                  </div>
                )
              })
            )}
          </section>
        )}

        {/* Section 2: Exceptions (Runtime.exceptionThrown with safe workspace-relative path:line IDE jump) */}
        {showExceptions && (
          <section data-slot="browser-diag-exceptions" className="flex flex-col gap-1.5">
            {tab === 'all' && (
              <div className="flex items-center justify-between font-sans text-[11px] font-medium text-ink-3">
                <span>{t('browser.devtoolsExceptions')}</span>
                <span className="font-mono tabular-nums">{exceptionEntries.length}</span>
              </div>
            )}
            {exceptionEntries.length === 0 ? (
              tab === 'exceptions' ? (
                <div className="py-2 text-center font-sans text-[11.5px] text-ink-3">
                  {t('browser.exceptionsEmpty')}
                </div>
              ) : null
            ) : (
              exceptionEntries.map((entry, idx) => {
                const rowId = `ex${idx + 1}`
                const parsed = parseExceptionFrame(entry.text)
                const canJump = Boolean(parsed.safePath && parsed.line != null && canOpenWorkspaceFile && onOpenFileInIde)
                return (
                  <div
                    key={`${rowId}-${entry.timestamp_ms}`}
                    data-exception-entry={rowId}
                    className="flex items-start justify-between gap-2 rounded-[var(--r-xs)] border-l-2 border-l-[var(--red)] bg-inset px-2.5 py-2"
                  >
                    <div className="min-w-0 flex-1 break-words">
                      <div className="text-red-ink">{parsed.message}</div>
                      {parsed.rawLocation && (
                        <div className="mt-1 flex items-center gap-1.5 text-[11px]">
                          {canJump && parsed.safePath && parsed.line != null ? (
                            <button
                              type="button"
                              data-exception-jump-path={parsed.safePath}
                              data-exception-jump-line={parsed.line}
                              onClick={() => onOpenFileInIde?.(parsed.safePath!, parsed.line!)}
                              className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] bg-surface px-1.5 py-0.5 font-mono text-accent-ink underline-offset-2 shadow-[inset_0_0_0_1px_var(--line)] hover:underline"
                            >
                              <Icon name="file-code" size={11} />
                              <span>{parsed.rawLocation}</span>
                            </button>
                          ) : (
                            <code
                              data-exception-unsafe-location={parsed.rawLocation}
                              className="rounded-[var(--r-xs)] bg-surface px-1.5 py-0.5 text-ink-3"
                            >
                              {parsed.rawLocation}
                            </code>
                          )}
                        </div>
                      )}
                    </div>
                    <Button
                      size="xs"
                      data-devtools-exception-send={rowId}
                      onClick={() => onAttachEntryToDraft(entry.text, 'exception', entry.text)}
                    >
                      {t('browser.sendToAgent')}
                    </Button>
                  </div>
                )
              })
            )}
          </section>
        )}

        {/* Section 3: Network (sanitized URL preserving path + redacted query values, 4xx/5xx highlighted) */}
        {showNetwork && (
          <section data-slot="browser-diag-network" className="flex flex-col gap-1.5">
            {tab === 'all' && (
              <div className="flex items-center justify-between font-sans text-[11px] font-medium text-ink-3">
                <span>{t('browser.devtoolsNetwork')}</span>
                <span className="font-mono tabular-nums">
                  {failedNetworkCount > 0
                    ? t('browser.networkFailedCount', { failed: failedNetworkCount, total: networkEntries.length })
                    : networkEntries.length}
                </span>
              </div>
            )}
            {networkEntries.length === 0 ? (
              <div className="py-2 text-center font-sans text-[11.5px] text-ink-3">
                {t('browser.diagnosticsEmpty')}
              </div>
            ) : (
              networkEntries.map((req) => {
                const isErr = isNetworkErrorEntry(req)
                const badgeVariant = isErr ? 'err' : req.status && req.status >= 300 ? 'neutral' : 'ok'
                const dotTone = isErr ? 'err' : req.status && req.status >= 300 ? 'info' : 'on'
                return (
                  <div
                    key={req.request_id}
                    data-network-entry={req.request_id}
                    data-network-failed={isErr ? 'true' : 'false'}
                    className={[
                      'flex items-center justify-between gap-2 rounded-[var(--r-xs)] bg-inset px-2.5 py-2',
                      isErr ? 'border-l-2 border-l-[var(--red)]' : '',
                    ].join(' ')}
                  >
                    <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
                      <Badge variant={badgeVariant} data-network-status={req.status ?? 'err'}>
                        <Dot tone={dotTone} />
                        {req.status ?? 'ERR'}
                      </Badge>
                      <span className="font-semibold text-ink">{req.method}</span>
                      <span
                        data-network-url={req.request_id}
                        className="min-w-0 break-all text-ink-2"
                      >
                        {req.origin}
                      </span>
                      {req.failed_error && (
                        <span className="text-[11px] text-red-ink">{req.failed_error}</span>
                      )}
                      {req.elapsed_ms != null && (
                        <span className="text-ink-3 tabular-nums">{req.elapsed_ms}ms</span>
                      )}
                    </div>
                    <Button
                      size="xs"
                      data-devtools-network-send={req.request_id}
                      onClick={() =>
                        onAttachEntryToDraft(
                          `${req.method} ${req.origin} (${req.status ?? req.failed_error ?? 'err'})`,
                          `network:${req.request_id}`,
                          `${req.method} ${req.origin} -> ${req.status ?? req.failed_error ?? 'err'}`,
                        )
                      }
                    >
                      {t('browser.sendToAgent')}
                    </Button>
                  </div>
                )
              })
            )}
          </section>
        )}

        {/* Optional Elements Tab */}
        {showElements && (
          <section data-slot="browser-diag-elements" className="flex flex-col gap-1.5">
            {elements.length === 0 ? (
              <div className="py-2 text-center font-sans text-[11.5px] text-ink-3">
                {t('browser.diagnosticsEmpty')}
              </div>
            ) : (
              elements.map((el) => (
                <div
                  key={el.id}
                  className="flex items-center justify-between gap-2 rounded-[var(--r-xs)] bg-inset px-2.5 py-2"
                >
                  <span className="truncate text-ink-2">{el.domSnippet || el.selector}</span>
                  <Button
                    size="xs"
                    onClick={() => onAttachEntryToDraft(el.label, el.selector, el.domSnippet)}
                  >
                    {t('browser.sendToAgent')}
                  </Button>
                </div>
              ))
            )}
          </section>
        )}
      </div>
    </div>
  )
}
