// Wave 3.4B Unified Right Workbench Interactive Artifact Preview Pane (D42-2).
// - 38px single-row compact toolbar: title + type badge + `[ShieldCheck] 离线隔离沙箱` +
//   Segmented `预览 | 源码` + context controls (HTML Desktop/Mobile, CSV search, MD TOC) + 1-click Export.
// - Supports all 5 offline self-contained artifact kinds: Markdown, CSV, SVG, Mermaid, HTML.
// - Fallback notice (left 2px --orange bar) on syntax error, CSV corruption, or tripwire intercept.
import { useCallback, useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  Download,
  FileCode2,
  ListTree,
  Monitor,
  Search,
  ShieldAlert,
  ShieldCheck,
  Smartphone,
  X,
} from 'lucide-react'
import { useAppStore } from '@/store'
import type { ArtifactKind } from '@/stores/artifactsSlice'
import type { ArtifactExportKind } from '@/transport'
import { CodeBlock, MarkdownBody } from '@/components/MarkdownBody'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Input } from '@/components/ui/input'
import { ArtifactCsvView } from './ArtifactCsvView'
import { ArtifactMermaidView } from './ArtifactMermaidView'
import { ArtifactSandboxFrame } from './ArtifactSandboxFrame'
import { ArtifactSvgCanvas } from './ArtifactSvgCanvas'
import { csvToJsonString, parseRfc4180Csv, sanitizeSvgMarkup } from './artifactCsp'

const KIND_BADGE_LABEL: Record<ArtifactKind, string> = {
  markdown: 'MD',
  csv: 'CSV',
  svg: 'SVG',
  mermaid: 'Mermaid',
  html: 'HTML',
}

const DEFAULT_EXPORT_KIND: Record<ArtifactKind, ArtifactExportKind> = {
  markdown: 'md',
  csv: 'csv',
  svg: 'svg',
  mermaid: 'md',
  html: 'html',
}

const SOURCE_LANG_BY_KIND: Record<ArtifactKind, string> = {
  markdown: 'markdown',
  csv: 'text',
  svg: 'html',
  mermaid: 'text',
  html: 'html',
}

interface MarkdownHeading {
  level: number
  text: string
}

function extractMarkdownHeadings(md: string): MarkdownHeading[] {
  const out: MarkdownHeading[] = []
  let inFence = false
  for (const line of md.split(/\r?\n/)) {
    if (/^\s*```/.test(line)) {
      inFence = !inFence
      continue
    }
    if (inFence) continue
    const match = /^(#{1,4})\s+(.+?)\s*#*$/.exec(line)
    if (match) {
      out.push({ level: match[1].length, text: match[2].trim() })
    }
  }
  return out
}

function suggestedFilename(title: string, ext: ArtifactExportKind): string {
  const base = title
    .trim()
    .replace(/[/\\:*?"<>|]+/g, '-')
    .replace(/\s+/g, '-')
    .replace(/\.[^.]+$/, '')
  return `${base || 'artifact'}.${ext}`
}

export function ArtifactPreviewPane() {
  const { t } = useTranslation()
  const artifacts = useAppStore((s) => s.artifacts)
  const activeArtifactId = useAppStore((s) => s.activeArtifactId)
  const viewMode = useAppStore((s) => s.artifactViewMode)
  const fallbackNotice = useAppStore((s) => s.artifactFallbackNotice)
  const isWorkbenchResizing = useAppStore((s) => s.isWorkbenchResizing)
  const sidecarOpen = useAppStore((s) => s.sidecarOpen)
  const activeWorkbenchTabKind = useAppStore(
    (s) =>
      (s.workbenchTabs.find((tb) => tb.id === s.activeWorkbenchTabId) ?? s.workbenchTabs[0] ?? null)
        ?.kind ?? null,
  )
  const selectArtifact = useAppStore((s) => s.selectArtifact)
  const closeArtifactPreview = useAppStore((s) => s.closeArtifactPreview)
  const setArtifactViewMode = useAppStore((s) => s.setArtifactViewMode)
  const triggerArtifactFallback = useAppStore((s) => s.triggerArtifactFallback)
  const clearArtifactFallbackNotice = useAppStore((s) => s.clearArtifactFallbackNotice)
  const exportArtifactFile = useAppStore((s) => s.exportArtifactFile)

  const [htmlViewport, setHtmlViewport] = useState<'desktop' | 'mobile'>('desktop')
  const [csvSearch, setCsvSearch] = useState('')
  const [mdTocOpen, setMdTocOpen] = useState(false)
  const [isDocumentHidden, setIsDocumentHidden] = useState<boolean>(
    () => typeof document !== 'undefined' && document.hidden,
  )

  useEffect(() => {
    if (typeof document === 'undefined') return
    const onVisibilityChange = () => setIsDocumentHidden(document.hidden)
    document.addEventListener('visibilitychange', onVisibilityChange)
    return () => document.removeEventListener('visibilitychange', onVisibilityChange)
  }, [])

  const isWorkbenchArtifactVisible =
    sidecarOpen && activeWorkbenchTabKind === 'artifact' && !isDocumentHidden

  const activeArtifact =
    artifacts.find((a) => a.id === activeArtifactId) ?? artifacts[artifacts.length - 1] ?? null

  const mdHeadings = useMemo(
    () => (activeArtifact?.kind === 'markdown' ? extractMarkdownHeadings(activeArtifact.content) : []),
    [activeArtifact],
  )

  const handleFallback = useCallback(
    (reason: string) => {
      triggerArtifactFallback(reason)
    },
    [triggerArtifactFallback],
  )

  const handleExportHostContent = useCallback(
    (requestedKind?: ArtifactExportKind, customFilename?: string) => {
      if (!activeArtifact) return
      const kind = requestedKind ?? DEFAULT_EXPORT_KIND[activeArtifact.kind]
      const filename = customFilename ?? suggestedFilename(activeArtifact.title, kind)
      if (activeArtifact.kind === 'csv' && kind === 'json') {
        const parsed = parseRfc4180Csv(activeArtifact.content)
        if (!parsed.ok) return
        void exportArtifactFile({
          kind: 'json',
          filenameSuggested: filename,
          content: csvToJsonString(parsed.data),
          encoding: 'utf8',
        })
        return
      }
      if (activeArtifact.kind === 'svg' && kind === 'svg') {
        const sanitized = sanitizeSvgMarkup(activeArtifact.content)
        if (!sanitized) return
        void exportArtifactFile({
          kind: 'svg',
          filenameSuggested: filename,
          content: sanitized,
          encoding: 'utf8',
        })
        return
      }
      void exportArtifactFile({
        kind,
        filenameSuggested: filename,
        content: activeArtifact.content,
        encoding: 'utf8',
      })
    },
    [activeArtifact, exportArtifactFile],
  )

  if (!activeArtifact) {
    return (
      <div
        data-slot="artifact-preview-empty"
        className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center text-ink-3"
      >
        <span className="grid size-9 place-items-center rounded-[var(--r-card)] bg-inset text-ink-2 ring-1 ring-line-soft">
          <FileCode2 className="size-4" />
        </span>
        <div className="text-[13px] font-medium text-ink">{t('artifacts.emptyTitle')}</div>
        <p className="max-w-[280px] text-[12px] leading-relaxed text-ink-3">{t('artifacts.emptyDesc')}</p>
      </div>
    )
  }

  return (
    <div data-slot="artifact-preview-pane" data-artifact-kind={activeArtifact.kind} className="flex h-full min-h-0 flex-col bg-surface">
      {/* Optional multi-artifact selector strip */}
      {artifacts.length > 1 && (
        <div className="flex shrink-0 items-center gap-1 overflow-x-auto border-b border-line-soft bg-page/60 px-2.5 py-1">
          {artifacts.map((art) => {
            const active = art.id === activeArtifact.id
            return (
              <div
                key={art.id}
                className={[
                  'inline-flex h-6 max-w-[160px] shrink-0 items-center gap-1 rounded-[6px] px-2 text-[11px]',
                  active ? 'bg-surface font-medium text-ink shadow-[var(--shadow-xs)]' : 'text-ink-2 hover:bg-hover',
                ].join(' ')}
              >
                <button
                  type="button"
                  onClick={() => selectArtifact(art.id)}
                  className="min-w-0 flex-1 cursor-pointer truncate text-left"
                  title={art.title}
                >
                  {art.title}
                </button>
                <button
                  type="button"
                  aria-label={t('common.close')}
                  onClick={() => closeArtifactPreview(art.id)}
                  className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover-2 hover:text-ink"
                >
                  <X className="size-2.5" />
                </button>
              </div>
            )
          })}
        </div>
      )}

      {/* 38px Single-Row Compact Toolbar */}
      <div
        data-slot="artifact-toolbar"
        className="flex h-[38px] min-w-0 shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-surface px-3"
      >
        <div className="flex min-w-0 flex-1 items-center gap-1.5">
          <span
            data-artifact-title
            title={activeArtifact.title}
            className="min-w-0 truncate text-[12.5px] font-medium text-ink"
          >
            {activeArtifact.title}
          </span>
          <span
            data-artifact-type-badge
            className="shrink-0 rounded-[5px] bg-inset px-1.5 py-0.5 font-mono text-[10px] font-medium text-ink-3 ring-1 ring-line-soft"
          >
            {KIND_BADGE_LABEL[activeArtifact.kind]}
          </span>
          <span
            data-artifact-security-badge
            title={t('artifacts.sandboxSecurityTooltip')}
            className="inline-flex min-w-0 items-center gap-1 rounded-[5px] bg-inset px-1.5 py-0.5 text-[10.5px] text-ink-2 ring-1 ring-line-soft"
          >
            <ShieldCheck className="size-3 shrink-0 text-ink-2" aria-hidden="true" />
            <span className="min-w-0 truncate">{t('artifacts.sandboxSecurityBadge')}</span>
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          {viewMode === 'preview' && activeArtifact.kind === 'html' && (
            <div className="inline-flex items-center rounded-[7px] bg-inset p-0.5 ring-1 ring-line-soft">
              <button
                type="button"
                data-artifact-viewport="desktop"
                aria-label={t('artifacts.viewportDesktop')}
                title={t('artifacts.viewportDesktop')}
                onClick={() => setHtmlViewport('desktop')}
                className={[
                  'hx-focus inline-flex size-5 cursor-pointer items-center justify-center rounded-[5px]',
                  htmlViewport === 'desktop' ? 'bg-surface text-ink shadow-[var(--shadow-xs)]' : 'text-ink-3 hover:text-ink',
                ].join(' ')}
              >
                <Monitor className="size-3" />
              </button>
              <button
                type="button"
                data-artifact-viewport="mobile"
                aria-label={t('artifacts.viewportMobile')}
                title={t('artifacts.viewportMobile')}
                onClick={() => setHtmlViewport('mobile')}
                className={[
                  'hx-focus inline-flex size-5 cursor-pointer items-center justify-center rounded-[5px]',
                  htmlViewport === 'mobile' ? 'bg-surface text-ink shadow-[var(--shadow-xs)]' : 'text-ink-3 hover:text-ink',
                ].join(' ')}
              >
                <Smartphone className="size-3" />
              </button>
            </div>
          )}

          {viewMode === 'preview' && activeArtifact.kind === 'csv' && (
            <div className="w-[126px]">
              <Input
                data-csv-search-input
                value={csvSearch}
                onChange={(e) => setCsvSearch(e.target.value)}
                placeholder={t('artifacts.csvSearchPlaceholder')}
                aria-label={t('artifacts.csvSearchPlaceholder')}
                leading={<Search className="size-3 text-ink-3" />}
                className="h-6 text-[11px]"
              />
            </div>
          )}

          {viewMode === 'preview' && activeArtifact.kind === 'markdown' && mdHeadings.length > 0 && (
            <button
              type="button"
              data-md-toc-toggle
              aria-pressed={mdTocOpen}
              title={t('artifacts.markdownToc')}
              onClick={() => setMdTocOpen((v) => !v)}
              className={[
                'hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded-[6px]',
                mdTocOpen ? 'bg-hover-2 text-ink' : 'text-ink-3 hover:bg-hover hover:text-ink',
              ].join(' ')}
            >
              <ListTree className="size-3.5" />
            </button>
          )}

          <Segmented
            aria-label={t('artifacts.viewModeAria')}
            value={viewMode}
            onValueChange={(v) => setArtifactViewMode(v === 'source' ? 'source' : 'preview')}
          >
            <SegmentedItem value="preview" data-artifact-mode="preview">
              {t('artifacts.modePreview')}
            </SegmentedItem>
            <SegmentedItem value="source" data-artifact-mode="source">
              {t('artifacts.modeSource')}
            </SegmentedItem>
          </Segmented>

          {activeArtifact.kind === 'csv' && (
            <button
              type="button"
              data-artifact-export-json
              title={t('artifacts.exportJson')}
              onClick={() => handleExportHostContent('json')}
              className="hx-focus inline-flex h-6 cursor-pointer items-center rounded-[6px] px-1.5 font-mono text-[10.5px] text-ink-2 hover:bg-hover hover:text-ink"
            >
              JSON
            </button>
          )}

          <button
            type="button"
            data-artifact-export-btn
            aria-label={t('artifacts.exportFile')}
            title={t('artifacts.exportFile')}
            onClick={() => handleExportHostContent()}
            className="hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded-[6px] text-ink-2 hover:bg-hover hover:text-ink"
          >
            <Download className="size-3.5" />
          </button>
        </div>
      </div>

      {/* Fallback Security / Parse Warning Strip */}
      {fallbackNotice && (
        <div
          role="status"
          data-slot="artifact-fallback-banner"
          className="flex shrink-0 items-center justify-between gap-2 border-b border-line-soft border-l-2 border-l-[var(--orange)] bg-inset px-3 py-1.5 text-[11.5px] text-ink-2"
        >
          <div className="flex min-w-0 items-center gap-1.5">
            <ShieldAlert className="size-3.5 shrink-0 text-orange-ink" aria-hidden="true" />
            <span className="min-w-0 truncate" title={fallbackNotice}>
              {fallbackNotice}
            </span>
          </div>
          <button
            type="button"
            aria-label={t('common.close')}
            onClick={clearArtifactFallbackNotice}
            className="hx-focus shrink-0 cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
          >
            <X className="size-3" />
          </button>
        </div>
      )}

      {/* Artifact Body */}
      <div className="min-h-0 flex-1 overflow-hidden">
        {viewMode === 'source' ? (
          <div data-slot="artifact-source-view" className="h-full overflow-auto p-3">
            <CodeBlock
              code={activeArtifact.content}
              lang={activeArtifact.sourceLanguage ?? SOURCE_LANG_BY_KIND[activeArtifact.kind]}
              allowArtifactPreview={false}
            />
          </div>
        ) : activeArtifact.kind === 'markdown' ? (
          <div data-slot="artifact-markdown-view" className="flex h-full min-h-0">
            {mdTocOpen && mdHeadings.length > 0 && (
              <aside
                data-slot="artifact-markdown-toc"
                className="w-[180px] shrink-0 overflow-y-auto border-r border-line-soft bg-page/50 p-2.5 text-[11.5px]"
              >
                <div className="mb-1.5 text-[10.5px] font-semibold text-ink-3">{t('artifacts.markdownToc')}</div>
                <ul className="flex flex-col gap-1">
                  {mdHeadings.map((h, i) => (
                    <li
                      key={`${h.text}-${i}`}
                      style={{ paddingLeft: `${(h.level - 1) * 10}px` }}
                      className="truncate text-ink-2"
                      title={h.text}
                    >
                      {h.text}
                    </li>
                  ))}
                </ul>
              </aside>
            )}
            <div className="min-w-0 flex-1 overflow-y-auto p-4">
              <MarkdownBody className="msg-body hx-msg-body-text">{activeArtifact.content}</MarkdownBody>
            </div>
          </div>
        ) : activeArtifact.kind === 'csv' ? (
          <ArtifactCsvView
            key={activeArtifact.id}
            content={activeArtifact.content}
            searchQuery={csvSearch}
            onFallback={handleFallback}
          />
        ) : activeArtifact.kind === 'svg' ? (
          <ArtifactSvgCanvas
            key={activeArtifact.id}
            svg={activeArtifact.content}
            title={activeArtifact.title}
            onExportSvg={(sanitized) =>
              void exportArtifactFile({
                kind: 'svg',
                filenameSuggested: suggestedFilename(activeArtifact.title, 'svg'),
                content: sanitized,
                encoding: 'utf8',
              })
            }
            onExportPng={(pngBase64) =>
              void exportArtifactFile({
                kind: 'png',
                filenameSuggested: suggestedFilename(activeArtifact.title, 'png'),
                content: pngBase64,
                encoding: 'base64',
              })
            }
            onFallback={handleFallback}
          />
        ) : activeArtifact.kind === 'mermaid' ? (
          <ArtifactMermaidView
            key={activeArtifact.id}
            source={activeArtifact.content}
            title={activeArtifact.title}
            onFallback={handleFallback}
            onExportSvg={(sanitized) =>
              void exportArtifactFile({
                kind: 'svg',
                filenameSuggested: suggestedFilename(activeArtifact.title, 'svg'),
                content: sanitized,
                encoding: 'utf8',
              })
            }
            onExportPng={(pngBase64) =>
              void exportArtifactFile({
                kind: 'png',
                filenameSuggested: suggestedFilename(activeArtifact.title, 'png'),
                content: pngBase64,
                encoding: 'base64',
              })
            }
          />
        ) : !isWorkbenchArtifactVisible ? (
          <div
            data-slot="artifact-workbench-hibernated"
            className="flex h-full flex-col items-center justify-center gap-1.5 bg-canvas/60 p-6 text-center text-[12px] text-ink-3"
          >
            <span>{t('artifacts.inlineIdlePausedHint')}</span>
          </div>
        ) : (
          <ArtifactSandboxFrame
            key={activeArtifact.id}
            content={activeArtifact.content}
            revision={activeArtifact.revision}
            title={activeArtifact.title}
            viewportMode={htmlViewport}
            isResizing={isWorkbenchResizing}
            onFallback={handleFallback}
            onExportRequest={(_kind, filenameSuggested) =>
              handleExportHostContent('html', suggestedFilename(filenameSuggested || activeArtifact.title, 'html'))
            }
          />
        )}
      </div>
    </div>
  )
}
