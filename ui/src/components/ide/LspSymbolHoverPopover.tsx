// ADE-CORE-P2 Wave P2-A: Keyboard-accessible LSP Hover / Goto-Definition / Find-References Popover.
// Displays symbol signature, source tier badge (`l0_lexer` / `l1_lsp`), warm/dormant LSP host badge,
// and interactive definition / references jump list.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowUpRight, Code2, Crosshair, Search, X } from 'lucide-react'
import type { LspLanguageId, LspPosition, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { EMPTY_LSP_INSTANCES, EMPTY_LSP_LOCATIONS, lspPositionKey } from '@/stores/codeIntelPulseSlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Dot } from '@/components/ui/dot'

export interface LspSymbolHoverPopoverProps {
  open: boolean
  workspaceScopeId: WorkspaceScopeId | null
  relPath: string | null
  position: LspPosition
  onClose: () => void
  onNavigateLocation: (relPath: string, line: number, col?: number) => void
}

function inferLspLanguageIdForPath(relPath: string | null): LspLanguageId | null {
  if (!relPath) return null
  const lower = relPath.toLowerCase()
  const dot = lower.lastIndexOf('.')
  if (dot <= 0) return null
  const ext = lower.slice(dot + 1)
  switch (ext) {
    case 'rs':
      return 'rust'
    case 'ts':
    case 'tsx':
    case 'mts':
    case 'cts':
      return 'type_script'
    case 'js':
    case 'jsx':
    case 'mjs':
    case 'cjs':
      return 'java_script'
    case 'py':
    case 'pyi':
      return 'python'
    case 'go':
      return 'go'
    case 'swift':
      return 'swift'
    case 'm':
    case 'mm':
      return 'obj_c'
    case 'c':
    case 'h':
    case 'cc':
    case 'cpp':
    case 'cxx':
    case 'hpp':
      return 'cpp'
    default:
      return null
  }
}

export function LspSymbolHoverPopover({
  open,
  workspaceScopeId,
  relPath,
  position,
  onClose,
  onNavigateLocation,
}: LspSymbolHoverPopoverProps) {
  const { t } = useTranslation()
  const posKey = workspaceScopeId && relPath ? lspPositionKey(workspaceScopeId, relPath, position) : ''
  const hoverResult = useAppStore((s) => (posKey ? (s.lspHoverByKey[posKey] ?? null) : null))
  const definitions = useAppStore((s) => (posKey ? (s.lspDefinitionByKey[posKey] ?? EMPTY_LSP_LOCATIONS) : EMPTY_LSP_LOCATIONS))
  const references = useAppStore((s) => (posKey ? (s.lspReferencesByKey[posKey] ?? EMPTY_LSP_LOCATIONS) : EMPTY_LSP_LOCATIONS))
  const referencesTruncated = useAppStore((s) => (posKey ? Boolean(s.lspReferencesTruncatedByKey[posKey]) : false))
  const lspHostStatus = useAppStore((s) => s.lspHostStatus)
  const codeIntelError = useAppStore((s) => s.codeIntelError)
  const hoverBusy = useAppStore((s) => Boolean(posKey && s.codeIntelBusyByKey[`hover:${posKey}`]))
  const defBusy = useAppStore((s) => Boolean(posKey && s.codeIntelBusyByKey[`def:${posKey}`]))
  const refsBusy = useAppStore((s) => Boolean(posKey && s.codeIntelBusyByKey[`refs:${posKey}`]))
  const queryLspHover = useAppStore((s) => s.queryLspHover)
  const queryLspGotoDefinition = useAppStore((s) => s.queryLspGotoDefinition)
  const queryLspFindReferences = useAppStore((s) => s.queryLspFindReferences)
  const refreshLspHostStatus = useAppStore((s) => s.refreshLspHostStatus)
  const [queriedDefKey, setQueriedDefKey] = useState<string | null>(null)
  const [queriedRefsKey, setQueriedRefsKey] = useState<string | null>(null)

  const posLine = position.line
  const posChar = position.character

  useEffect(() => {
    if (!open || !workspaceScopeId || !relPath) return
    let cancelled = false
    void (async () => {
      await queryLspHover(workspaceScopeId, relPath, { line: posLine, character: posChar })
      if (!cancelled) void refreshLspHostStatus()
    })()
    return () => {
      cancelled = true
    }
  }, [open, workspaceScopeId, relPath, posLine, posChar, queryLspHover, refreshLspHostStatus])

  useEffect(() => {
    if (!open) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        onClose()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [open, onClose])

  if (!open || !workspaceScopeId || !relPath) return null

  const instances = lspHostStatus?.instances ?? EMPTY_LSP_INSTANCES
  const targetLangId = inferLspLanguageIdForPath(relPath)
  const scopeInstance = targetLangId
    ? instances.find(
        (i) => i.workspace_scope_id === workspaceScopeId && i.language_id === targetLangId,
      )
    : instances.find((i) => i.workspace_scope_id === workspaceScopeId)
  const isWarm = scopeInstance?.state === 'warm'
  const sourceTier: 'l1_lsp' | 'l0_lexer' = isWarm ? 'l1_lsp' : 'l0_lexer'
  const defEmpty = queriedDefKey === posKey && !defBusy && definitions.length === 0
  const refsEmpty = queriedRefsKey === posKey && !refsBusy && references.length === 0

  const handleGotoDefinition = async () => {
    const locs = await queryLspGotoDefinition(workspaceScopeId, relPath, { line: posLine, character: posChar })
    setQueriedDefKey(posKey)
    void refreshLspHostStatus()
    if (locs.length === 1) {
      onNavigateLocation(
        locs[0].rel_path,
        locs[0].range.start.line + 1,
        locs[0].range.start.character + 1,
      )
    }
  }

  const handleFindReferences = async () => {
    await queryLspFindReferences(workspaceScopeId, relPath, { line: posLine, character: posChar }, true)
    setQueriedRefsKey(posKey)
    void refreshLspHostStatus()
  }

  return (
    <div
      role="dialog"
      aria-label={t('p2a.lspPopoverTitle')}
      data-slot="lsp-symbol-hover-popover"
      data-lsp-source-tier={sourceTier}
      data-lsp-host-state={scopeInstance?.state ?? 'dormant'}
      className="z-20 flex w-[min(420px,calc(100%-24px))] flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-overlay)]"
    >
      <div className="flex items-center justify-between gap-2 border-b border-line-soft pb-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <Code2 className="size-3.5 shrink-0 text-ink-2" />
          <span className="truncate font-mono text-[12px] font-medium text-ink">
            {relPath}:{position.line + 1}:{position.character + 1}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <Badge variant={sourceTier === 'l1_lsp' ? 'info' : 'neutral'} data-lsp-tier-badge>
            {sourceTier === 'l1_lsp' ? t('p2a.tierL1Lsp') : t('p2a.tierL0Lexer')}
          </Badge>
          <Badge variant={isWarm ? 'ok' : 'neutral'} data-lsp-state-badge>
            <Dot tone={isWarm ? 'on' : 'off'} />
            {isWarm ? t('p2a.lspWarm') : t('p2a.lspDormant')}
          </Badge>
          <IconButton label={t('common.close')} size="sm" onClick={onClose}>
            <X className="size-3.5" />
          </IconButton>
        </div>
      </div>

      {!isWarm && (
        <div
          data-lsp-l0-fallback-notice
          className="rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11px] text-ink-2 ring-1 ring-line-soft"
        >
          {t('p2a.lspL0FallbackNotice')}
        </div>
      )}

      {codeIntelError && (
        <div
          role="alert"
          data-lsp-error
          className="rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11.5px] text-red-ink ring-1 ring-line"
        >
          {formatProtocolErrorMessage(codeIntelError)}
        </div>
      )}

      <div className="rounded-[var(--r-sm)] bg-inset p-2.5 font-mono text-[12px] whitespace-pre-wrap text-ink">
        {hoverBusy
          ? t('p2a.lspLoadingHover')
          : (hoverResult?.contents_markdown ?? t('p2a.lspNoHoverInfo'))}
      </div>

      <div className="flex flex-wrap items-center gap-1.5">
        <Button
          size="xs"
          variant="default"
          loading={defBusy}
          data-lsp-goto-def-btn
          onClick={() => void handleGotoDefinition()}
        >
          <Crosshair className="size-3" />
          {t('p2a.gotoDefinition')}
        </Button>
        <Button
          size="xs"
          variant="default"
          loading={refsBusy}
          data-lsp-find-refs-btn
          onClick={() => void handleFindReferences()}
        >
          <Search className="size-3" />
          {t('p2a.findReferences')}
        </Button>
      </div>

      {definitions.length > 0 ? (
        <div className="flex flex-col gap-1" data-lsp-definitions-list>
          <div className="text-[11.5px] font-medium text-ink-3">
            {t('p2a.definitionsCount', { count: definitions.length })}
          </div>
          {definitions.map((loc, idx) => (
            <button
              key={`def-${loc.rel_path}-${loc.range.start.line}-${idx}`}
              type="button"
              data-lsp-def-item
              onClick={() =>
                onNavigateLocation(
                  loc.rel_path,
                  loc.range.start.line + 1,
                  loc.range.start.character + 1,
                )
              }
              className="hx-focus flex w-full cursor-pointer items-center justify-between gap-2 rounded-[var(--r-xs)] bg-canvas px-2 py-1 text-left text-[12px] text-ink hover:bg-hover"
            >
              <span className="min-w-0 truncate font-mono">
                {loc.rel_path}:{loc.range.start.line + 1}
                {loc.preview ? ` — ${loc.preview}` : ''}
              </span>
              <ArrowUpRight className="size-3 shrink-0 text-ink-3" />
            </button>
          ))}
        </div>
      ) : defEmpty ? (
        <div
          data-lsp-definitions-empty
          className="rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink-3"
        >
          {t('p2a.lspNoDefinitions')}
        </div>
      ) : null}

      {references.length > 0 ? (
        <div className="flex flex-col gap-1" data-lsp-references-list>
          <div className="flex items-center justify-between text-[11.5px] font-medium text-ink-3">
            <span>{t('p2a.referencesCount', { count: references.length })}</span>
            {referencesTruncated && <span>{t('p2a.truncatedHint')}</span>}
          </div>
          {references.map((loc, idx) => (
            <button
              key={`ref-${loc.rel_path}-${loc.range.start.line}-${idx}`}
              type="button"
              data-lsp-ref-item
              onClick={() =>
                onNavigateLocation(
                  loc.rel_path,
                  loc.range.start.line + 1,
                  loc.range.start.character + 1,
                )
              }
              className="hx-focus flex w-full cursor-pointer items-center justify-between gap-2 rounded-[var(--r-xs)] bg-canvas px-2 py-1 text-left text-[12px] text-ink hover:bg-hover"
            >
              <span className="min-w-0 truncate font-mono">
                {loc.rel_path}:{loc.range.start.line + 1}
                {loc.preview ? ` — ${loc.preview}` : ''}
              </span>
              <ArrowUpRight className="size-3 shrink-0 text-ink-3" />
            </button>
          ))}
        </div>
      ) : refsEmpty ? (
        <div
          data-lsp-references-empty
          className="rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink-3"
        >
          {t('p2a.lspNoReferences')}
        </div>
      ) : null}
    </div>
  )
}
