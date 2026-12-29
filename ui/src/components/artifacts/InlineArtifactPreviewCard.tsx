// V38 item:660 Inline HTML/SVG Interactive Preview Card (INV-V38-D07/D08, D37 neutral <= 220L).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  Check, ChevronDown, ChevronUp, Code2, Copy, Download, Eye, FileCode2,
  Image as ImageIcon, LayoutTemplate, Moon, PanelRightOpen, Play, Sun,
} from 'lucide-react'
import type { SessionId, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { tokenizeCode } from '@/lib/codeHighlight'
import { IconButton } from '@/components/ui/icon-button'
import { Button } from '@/components/ui/button'
import { ArtifactSandboxFrame } from './ArtifactSandboxFrame'
import { sanitizeSvgMarkup } from './artifactCsp'
import {
  extractInlineArtifactTitle, INLINE_ARTIFACT_HEIGHT_BOUNDS, inlineArtifactPool,
  inlineContentFingerprint, isInteractiveSvgMarkup, needsDarkModeLightCanvas, readInlineReceiptContent,
  type InlineArtifactKind, type InlinePoolSlotState,
} from './inlineArtifactPool'

const LOAD_TIMEOUT_MS = 8000

export interface InlineArtifactPreviewCardProps {
  id: string; kind: InlineArtifactKind; content?: string | null; sourceLanguage?: string; title?: string
  relPath?: string | null; absPath?: string | null; sessionId?: SessionId | null; workspaceScopeId?: WorkspaceScopeId | null
  mergedFilePath?: string | null; dedupFingerprints?: ReadonlySet<string>
  onLoadedContent?: (c: string) => void; onDuplicateDetected?: (id: string, fp: string, path: string) => void
}

export function InlineArtifactPreviewCard({
  id, kind, content: directContent = null, sourceLanguage, title: explicitTitle, relPath = null, absPath = null,
  sessionId = null, workspaceScopeId = null, mergedFilePath = null, dedupFingerprints, onLoadedContent, onDuplicateDetected,
}: InlineArtifactPreviewCardProps) {
  const { t } = useTranslation()
  const client = useAppStore((s) => s.client)
  const themePref = useAppStore((s) => s.themePref)
  const openArtifactPreview = useAppStore((s) => s.openArtifactPreview)
  const selectArtifact = useAppStore((s) => s.selectArtifact)
  const openWorkbenchTab = useAppStore((s) => s.openWorkbenchTab)
  const exportArtifactFile = useAppStore((s) => s.exportArtifactFile)
  const collapsed = useAppStore((s) => Boolean(s.inlineCollapsedByKey[id]))
  const setInlineArtifactCollapsed = useAppStore((s) => s.setInlineArtifactCollapsed)

  const cardRef = useRef<HTMLDivElement | null>(null)
  const exportWrapRef = useRef<HTMLDivElement | null>(null)
  const mountedRef = useRef(true)
  const loadingRef = useRef(false)
  const isIntersectingRef = useRef(false)
  const [loadedContent, setLoadedContent] = useState<string | null>(null)
  const [fileError, setFileError] = useState<string | null>(null)
  const [viewMode, setViewMode] = useState<'preview' | 'source'>('preview')
  const [linked, setLinked] = useState(false)
  const [poolState, setPoolState] = useState<InlinePoolSlotState>('idle')
  const [frameReady, setFrameReady] = useState(false)
  const [errorReason, setErrorReason] = useState<string | null>(null)
  const [retrySeq, setRetrySeq] = useState(0)
  const [measuredHeight, setMeasuredHeight] = useState<number>(INLINE_ARTIFACT_HEIGHT_BOUNDS.initial)
  const [isOverflowing, setIsOverflowing] = useState(false)
  const [lightCanvasPref, setLightCanvasPref] = useState<boolean | null>(null)
  const [copied, setCopied] = useState(false)
  const [svgMenuOpen, setSvgMenuOpen] = useState(false)
  const [staticSvgBlobUrl, setStaticSvgBlobUrl] = useState<string | null>(null)

  const refs = useRef({ loadedContent, directContent, dedupFingerprints, onLoadedContent, onDuplicateDetected })
  useEffect(() => { refs.current = { loadedContent, directContent, dedupFingerprints, onLoadedContent, onDuplicateDetected } }, [loadedContent, directContent, dedupFingerprints, onLoadedContent, onDuplicateDetected])

  const resolvedContent = directContent ?? loadedContent
  const isEmpty = resolvedContent !== null && resolvedContent.trim().length === 0
  const isInteractiveSvg = kind === 'svg' && resolvedContent !== null && isInteractiveSvgMarkup(resolvedContent)
  const isPureStaticSvg = kind === 'svg' && resolvedContent !== null && !isInteractiveSvg
  const displayPath = mergedFilePath ?? relPath ?? absPath
  const fallbackTitle = kind === 'svg' ? t('artifacts.inlineDefaultSvgTitle') : t('artifacts.inlineDefaultHtmlTitle')
  const resolvedTitle = explicitTitle || (resolvedContent ? extractInlineArtifactTitle(kind, resolvedContent, fallbackTitle) : fallbackTitle)
  const isDarkTheme = themePref === 'dark' || (typeof document !== 'undefined' && document.documentElement.dataset.theme === 'dark')
  const lightCanvasActive = isDarkTheme && (lightCanvasPref ?? (resolvedContent ? needsDarkModeLightCanvas(kind, resolvedContent) : false))
  const effectiveError = fileError ?? errorReason
  const canObserve = !linked && viewMode === 'preview' && !isEmpty && !effectiveError
  const awaitingDedupProbe = directContent === null && loadedContent === null && !effectiveError && Boolean(dedupFingerprints?.size)
  const shouldRenderStaticSvgImg = isPureStaticSvg && !collapsed && !linked && viewMode === 'preview' && !isEmpty && !effectiveError
  const sanitizedStaticSvg = useMemo(
    () => (shouldRenderStaticSvgImg && resolvedContent ? sanitizeSvgMarkup(resolvedContent) : ''),
    [shouldRenderStaticSvgImg, resolvedContent],
  )
  const activeStaticSvgUrl = sanitizedStaticSvg ? staticSvgBlobUrl : null

  useEffect(() => {
    let cancelled = false
    if (!sanitizedStaticSvg) {
      queueMicrotask(() => {
        if (!cancelled) setStaticSvgBlobUrl(null)
      })
      return () => {
        cancelled = true
      }
    }
    const blob = new Blob([sanitizedStaticSvg], { type: 'image/svg+xml;charset=utf-8' })
    const url = URL.createObjectURL(blob)
    queueMicrotask(() => {
      if (!cancelled) setStaticSvgBlobUrl(url)
    })
    return () => {
      cancelled = true
      URL.revokeObjectURL(url)
    }
  }, [sanitizedStaticSvg])

  const loadSourceB = useCallback(async (): Promise<{ text: string | null; duplicate: boolean }> => {
    if (refs.current.directContent !== null) return { text: refs.current.directContent, duplicate: false }
    if (refs.current.loadedContent !== null) return { text: refs.current.loadedContent, duplicate: false }
    if (loadingRef.current || (!relPath && !absPath)) return { text: null, duplicate: false }
    loadingRef.current = true
    try {
      const res = await readInlineReceiptContent(client, { absPath, relPath, sessionId, workspaceScopeId, isStillValid: () => mountedRef.current })
      if (!mountedRef.current) return { text: null, duplicate: false }
      if (res.text === null) { setFileError(t(`artifacts.${res.errorKey ?? 'inlineLoadFailed'}`)); return { text: null, duplicate: false } }
      const fp = inlineContentFingerprint(kind, res.text)
      if (refs.current.dedupFingerprints?.has(fp)) { refs.current.onDuplicateDetected?.(id, fp, relPath ?? absPath ?? ''); return { text: res.text, duplicate: true } }
      refs.current.loadedContent = res.text; setLoadedContent(res.text); refs.current.onLoadedContent?.(res.text)
      return { text: res.text, duplicate: false }
    } finally { loadingRef.current = false }
  }, [id, kind, relPath, absPath, client, sessionId, workspaceScopeId, t])
  const loadSourceBRef = useRef(loadSourceB)
  useEffect(() => { loadSourceBRef.current = loadSourceB }, [loadSourceB])

  useEffect(() => {
    mountedRef.current = true
    const unreg = inlineArtifactPool.register(
      id,
      (next) => {
        if (!mountedRef.current) return
        setPoolState(next)
        if (next !== 'active') setFrameReady(false)
        if (next === 'hibernated' && refs.current.directContent === null && refs.current.loadedContent !== null) {
          refs.current.loadedContent = null
          setLoadedContent(null)
        }
      },
      sessionId,
    )
    return () => { mountedRef.current = false; unreg() }
  }, [id, sessionId])

  useEffect(() => {
    if (collapsed && refs.current.directContent === null && refs.current.loadedContent !== null) {
      refs.current.loadedContent = null
      setLoadedContent(null)
    }
  }, [collapsed])

  useEffect(() => {
    if (!canObserve || collapsed) {
      isIntersectingRef.current = false
      inlineArtifactPool.release(id, 'idle')
      return
    }
    if (isPureStaticSvg) {
      isIntersectingRef.current = false
      inlineArtifactPool.release(id, 'idle')
      return
    }
    const activate = () => {
      const existing = refs.current.directContent ?? refs.current.loadedContent
      if (existing !== null) {
        if (kind === 'svg' && !isInteractiveSvgMarkup(existing)) return
        inlineArtifactPool.setVisible(id, true)
        return
      }
      void loadSourceBRef.current().then(({ text, duplicate }) => {
        if (!mountedRef.current || !isIntersectingRef.current || duplicate || text === null || !text.trim()) return
        if (kind === 'svg' && !isInteractiveSvgMarkup(text)) return
        inlineArtifactPool.setVisible(id, true)
      })
    }
    const node = cardRef.current
    if (!node || typeof IntersectionObserver === 'undefined') { isIntersectingRef.current = true; activate(); return }
    const io = new IntersectionObserver(
      (list) => {
        const hit = list.some((e) => e.isIntersecting)
        isIntersectingRef.current = hit
        if (hit) activate()
        else inlineArtifactPool.setVisible(id, false)
      },
      { rootMargin: '40px 0px' },
    )
    io.observe(node)
    return () => { isIntersectingRef.current = false; io.disconnect(); inlineArtifactPool.setVisible(id, false) }
  }, [id, kind, canObserve, collapsed, isPureStaticSvg])

  useEffect(() => {
    if (!svgMenuOpen) return
    const onDown = (e: PointerEvent) => { if (!exportWrapRef.current?.contains(e.target as Node)) setSvgMenuOpen(false) }
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') setSvgMenuOpen(false) }
    document.addEventListener('pointerdown', onDown); window.addEventListener('keydown', onKey)
    return () => { document.removeEventListener('pointerdown', onDown); window.removeEventListener('keydown', onKey) }
  }, [svgMenuOpen])

  useEffect(() => {
    if (isPureStaticSvg || poolState !== 'active' || frameReady || effectiveError || !resolvedContent) return
    const timer = setTimeout(() => { if (mountedRef.current) { setErrorReason(t('artifacts.inlineLoadTimeout')); inlineArtifactPool.release(id, 'idle') } }, LOAD_TIMEOUT_MS)
    return () => clearTimeout(timer)
  }, [isPureStaticSvg, poolState, frameReady, effectiveError, resolvedContent, id, t])

  const tokenizedLines = useMemo(() => (!collapsed && viewMode === 'source' && resolvedContent ? tokenizeCode(resolvedContent, kind === 'svg' ? 'xml' : 'html') : null), [collapsed, viewMode, resolvedContent, kind])
  const handleExpandWorkbench = async () => { const { text, duplicate } = await loadSourceB(); setSvgMenuOpen(false); if (duplicate || text === null) return; openArtifactPreview({ id, title: resolvedTitle, kind, content: text, sessionId, sourceLanguage: sourceLanguage ?? kind }); inlineArtifactPool.release(id, 'idle'); setLinked(true) }
  const handleExport = async () => { const { text, duplicate } = await loadSourceB(); setSvgMenuOpen(false); if (duplicate || text === null) return; const base = resolvedTitle.replace(/[/\\:*?"<>|]+/g, '-').replace(/\.[^.]+$/, '') || 'preview'; await exportArtifactFile({ kind, filenameSuggested: `${base}.${kind}`, content: text }) }
  const handleCopy = async () => { const { text } = await loadSourceB(); setSvgMenuOpen(false); if (text === null) return; void navigator.clipboard?.writeText(text).catch(() => {}); setCopied(true); setTimeout(() => { if (mountedRef.current) setCopied(false) }, 1600) }
  const handleRetry = () => { setErrorReason(null); setFileError(null); setFrameReady(false); setRetrySeq((n) => n + 1); void loadSourceB().then(({ text, duplicate }) => { if (mountedRef.current && !duplicate && text !== null && text.trim() && !(kind === 'svg' && !isInteractiveSvgMarkup(text))) inlineArtifactPool.promote(id) }) }

  const statusTag = awaitingDedupProbe ? 'probing' : collapsed ? 'collapsed' : linked ? 'linked' : isEmpty ? 'empty' : viewMode === 'source' ? 'source' : effectiveError ? 'error' : isPureStaticSvg ? (activeStaticSvgUrl ? 'active' : 'loading') : poolState === 'hibernated' ? 'hibernated' : poolState === 'idle' ? 'idle' : frameReady ? 'active' : 'loading'
  const IconComp = displayPath ? FileCode2 : kind === 'svg' ? ImageIcon : LayoutTemplate

  return (
    <div ref={cardRef} data-slot={awaitingDedupProbe ? 'inline-artifact-probe' : 'inline-artifact-card'} data-inline-artifact-id={id} data-inline-artifact-kind={kind} data-inline-artifact-mode={isPureStaticSvg ? 'static_svg_img' : 'sandbox_iframe'} data-inline-artifact-state={statusTag}
      className={awaitingDedupProbe ? 'h-px w-full overflow-hidden' : 'my-2 w-full max-w-full overflow-hidden rounded-[var(--r-card)] bg-surface ring-1 ring-line'}>
      {!awaitingDedupProbe && (<>
        <div className="flex h-[34px] shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-inset px-2.5">
          <div className="flex min-w-0 items-center gap-1.5">
            <IconComp className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
            <span className="truncate text-[12px] font-medium text-ink" title={displayPath ?? resolvedTitle}>{displayPath ?? resolvedTitle}</span>
            <span className="shrink-0 rounded bg-hover px-1.5 py-0.5 font-mono text-[10px] text-ink-3">{kind.toUpperCase()}</span>
          </div>
          <div ref={exportWrapRef} className="relative flex shrink-0 items-center gap-0.5">
            <IconButton label={t('artifacts.inlineOpenWorkbench')} size="sm" data-inline-artifact-expand onClick={() => void handleExpandWorkbench()}><PanelRightOpen /></IconButton>
            <IconButton label={viewMode === 'source' ? t('artifacts.inlineBackToPreview') : t('artifacts.inlineViewSource')} size="sm" on={viewMode === 'source'} data-inline-artifact-source-toggle
              onClick={() => { void loadSourceB(); setLinked(false); setInlineArtifactCollapsed(id, false); setViewMode((m) => { const n = m === 'source' ? 'preview' : 'source'; if (n === 'source') inlineArtifactPool.release(id, 'idle'); return n }) }}>
              {viewMode === 'source' ? <Eye /> : <Code2 />}
            </IconButton>
            <IconButton label={t('artifacts.exportFile')} size="sm" data-inline-artifact-export onClick={() => (kind === 'svg' ? setSvgMenuOpen((v) => !v) : void handleExport())}><Download /></IconButton>
            <IconButton label={collapsed ? t('artifacts.inlineExpand') : t('artifacts.inlineCollapse')} size="sm" aria-expanded={!collapsed} data-inline-artifact-collapse onClick={() => setInlineArtifactCollapsed(id, !collapsed)}>
              {collapsed ? <ChevronDown /> : <ChevronUp />}
            </IconButton>
            {svgMenuOpen && kind === 'svg' && (
              <div data-inline-svg-export-menu className="absolute top-7 right-0 z-20 flex min-w-[144px] flex-col rounded-[var(--r-sm)] bg-surface p-1 shadow-[var(--shadow-overlay)] ring-1 ring-line">
                <button type="button" onClick={() => void handleExport()} className="cursor-pointer rounded px-2 py-1 text-left text-[12px] text-ink-2 hover:bg-hover hover:text-ink">{t('artifacts.inlineExportSvg')}</button>
                <button type="button" onClick={() => void handleCopy()} className="cursor-pointer rounded px-2 py-1 text-left text-[12px] text-ink-2 hover:bg-hover hover:text-ink">{t('artifacts.inlineCopySvg')}</button>
              </div>
            )}
          </div>
        </div>
        {!collapsed && (
        <div data-inline-artifact-body-wrap>
        {(linked ? (
          <div data-inline-artifact-linked-bar className="flex h-[40px] items-center justify-between gap-2 bg-inset/40 px-3 text-[12px] text-ink-2">
            <span className="truncate">{t('artifacts.inlineLinkedWorkbench')}</span>
            <div className="flex shrink-0 items-center gap-1.5"><Button size="xs" variant="ghost" onClick={() => { selectArtifact(id); openWorkbenchTab('artifact', resolvedTitle) }}>{t('artifacts.inlineFocusWorkbench')}</Button><Button size="xs" variant="default" data-inline-artifact-restore onClick={() => { setLinked(false); if (!isPureStaticSvg) inlineArtifactPool.promote(id) }}>{t('artifacts.inlineRestoreHere')}</Button></div>
          </div>
        ) : isEmpty ? (
          <div className="flex h-[64px] items-center justify-center bg-canvas/60 text-[12px] text-ink-3">{t('artifacts.inlineEmpty')}</div>
        ) : viewMode === 'source' ? (
          <div data-inline-artifact-source style={{ height: `${measuredHeight}px` }} className="relative overflow-auto bg-canvas/50 p-3 font-mono text-[12px] leading-relaxed">
            <button type="button" data-inline-artifact-copy onClick={() => void handleCopy()} className="hx-focus sticky top-0 float-right inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] bg-surface/90 px-2 py-0.5 text-[11px] text-ink-2 ring-1 ring-line-soft hover:bg-hover hover:text-ink">{copied ? <Check className="size-3" /> : <Copy className="size-3" />}<span>{copied ? t('common.copied') : t('common.copy')}</span></button>
            <pre className="hx-shiki mono m-0"><code>{tokenizedLines ? tokenizedLines.map((ln, i) => (<span key={i} className="hx-shiki-line">{ln.map((sp, j) => sp.className ? <span key={j} className={sp.className}>{sp.text}</span> : sp.text)}{i < tokenizedLines.length - 1 ? '\n' : null}</span>)) : (resolvedContent ?? '')}</code></pre>
          </div>
        ) : effectiveError ? (
          <div data-inline-artifact-error className="flex items-center justify-between gap-2 bg-inset/50 px-3 py-3 text-[12px]">
            <div className="flex min-w-0 items-center gap-2 text-ink-2"><span className="size-1.5 shrink-0 rounded-full bg-red" /><span className="truncate">{effectiveError}</span></div>
            <div className="flex shrink-0 items-center gap-1.5"><Button size="xs" variant="ghost" onClick={() => { setViewMode('source'); inlineArtifactPool.release(id, 'idle') }}>{t('artifacts.inlineViewSource')}</Button><Button size="xs" variant="default" data-inline-artifact-retry onClick={handleRetry}>{t('common.retry')}</Button></div>
          </div>
        ) : isPureStaticSvg ? (
          sanitizedStaticSvg ? (
            <div
              data-inline-static-svg-wrap
              className={['group/preview relative flex w-full items-center justify-center overflow-auto p-3', lightCanvasActive ? 'bg-white/95' : 'bg-surface'].join(' ')}
              style={{ minHeight: `${INLINE_ARTIFACT_HEIGHT_BOUNDS.min}px`, maxHeight: `${INLINE_ARTIFACT_HEIGHT_BOUNDS.max}px` }}
            >
              {activeStaticSvgUrl && (
                <img
                  data-slot="inline-static-svg-img"
                  src={activeStaticSvgUrl}
                  alt={resolvedTitle}
                  draggable={false}
                  className="max-h-[420px] max-w-full object-contain"
                />
              )}
              {isDarkTheme && (<button type="button" data-inline-artifact-canvas-toggle aria-label={lightCanvasActive ? t('artifacts.inlineFollowTheme') : t('artifacts.inlineLightCanvas')} title={lightCanvasActive ? t('artifacts.inlineFollowTheme') : t('artifacts.inlineLightCanvas')} onClick={() => setLightCanvasPref(!lightCanvasActive)} className="hx-focus absolute top-2 right-2 inline-flex size-6 cursor-pointer items-center justify-center rounded-[var(--r-xs)] bg-surface/90 text-ink-2 opacity-0 ring-1 ring-line transition-opacity group-hover/preview:opacity-100 focus-visible:opacity-100 hover:bg-hover hover:text-ink">{lightCanvasActive ? <Moon className="size-3" /> : <Sun className="size-3" />}</button>)}
            </div>
          ) : (
            <div data-inline-artifact-error className="flex items-center justify-between gap-2 bg-inset/50 px-3 py-3 text-[12px]">
              <div className="flex min-w-0 items-center gap-2 text-ink-2"><span className="size-1.5 shrink-0 rounded-full bg-red" /><span className="truncate">{t('artifacts.fallbackSvgError')}</span></div>
              <Button size="xs" variant="ghost" onClick={() => setViewMode('source')}>{t('artifacts.inlineViewSource')}</Button>
            </div>
          )
        ) : poolState === 'hibernated' ? (
          <div data-inline-artifact-hibernated style={{ height: `${measuredHeight}px` }} className="flex flex-col items-center justify-center gap-1.5 bg-canvas/60 px-3 text-center"><Button size="xs" variant="default" data-inline-artifact-resume onClick={() => { if (refs.current.directContent !== null || refs.current.loadedContent !== null) inlineArtifactPool.promote(id); else void loadSourceB().then(({ text, duplicate }) => { if (mountedRef.current && !duplicate && text !== null && text.trim()) inlineArtifactPool.promote(id) }) }}><Play className="size-3" /><span>{t('artifacts.inlineResume')}</span></Button><span className="text-[11px] text-ink-3">{t('artifacts.inlinePausedHint')}</span></div>
        ) : poolState === 'idle' || resolvedContent === null ? (
          <div data-inline-artifact-placeholder style={{ height: `${measuredHeight}px` }} className="flex flex-col items-center justify-center gap-1.5 bg-canvas/60 px-3 text-center text-[12px] text-ink-3"><IconComp className="size-4 text-ink-3" aria-hidden="true" /><span>{t('artifacts.inlineScrollToLoad')}</span></div>
        ) : (
          <div
            className="group/preview relative w-full"
            style={{ minHeight: `${measuredHeight}px` }}
            onPointerEnter={() => inlineArtifactPool.setHoveringActiveFrame(id, true)}
            onPointerLeave={() => inlineArtifactPool.setHoveringActiveFrame(id, false)}
          >
            <ArtifactSandboxFrame variant="inline" heightBounds={INLINE_ARTIFACT_HEIGHT_BOUNDS} lightCanvasOverride={lightCanvasActive} content={resolvedContent} revision={retrySeq + 1} title={t('artifacts.inlineFrameTitle', { title: resolvedTitle })} viewportMode="desktop" isResizing={false} onReady={() => setFrameReady(true)} onHeightChange={(h, over) => { setMeasuredHeight(h); setIsOverflowing(over) }} onFallback={(r) => { setErrorReason(r); inlineArtifactPool.release(id, 'idle') }} onStageError={(r) => { setErrorReason(r); inlineArtifactPool.release(id, 'idle') }} onExportRequest={(k, name) => void exportArtifactFile({ kind: k, filenameSuggested: name, content: resolvedContent })} />
            {!frameReady && (<div data-inline-artifact-loading className="absolute inset-0 flex items-center justify-center gap-2 bg-surface/90 text-[12px] text-ink-2"><span className="hx-spin inline-block size-3.5 rounded-full border-2 border-line-strong border-t-ink" aria-hidden="true" /><span>{t('artifacts.inlineLoading')}</span></div>)}
            {isDarkTheme && (<button type="button" data-inline-artifact-canvas-toggle aria-label={lightCanvasActive ? t('artifacts.inlineFollowTheme') : t('artifacts.inlineLightCanvas')} title={lightCanvasActive ? t('artifacts.inlineFollowTheme') : t('artifacts.inlineLightCanvas')} onClick={() => setLightCanvasPref(!lightCanvasActive)} className="hx-focus absolute top-2 right-2 inline-flex size-6 cursor-pointer items-center justify-center rounded-[var(--r-xs)] bg-surface/90 text-ink-2 opacity-0 ring-1 ring-line transition-opacity group-hover/preview:opacity-100 focus-visible:opacity-100 hover:bg-hover hover:text-ink">{lightCanvasActive ? <Moon className="size-3" /> : <Sun className="size-3" />}</button>)}
            {isOverflowing && (<button type="button" data-inline-artifact-overflow-expand onClick={() => void handleExpandWorkbench()} className="hx-focus absolute right-2 bottom-2 inline-flex cursor-pointer items-center gap-1 rounded-full bg-surface/95 px-2.5 py-1 text-[11px] font-medium text-ink-2 shadow-[var(--shadow-sm)] ring-1 ring-line hover:bg-hover hover:text-ink"><span>{t('artifacts.inlineExpandFullView')}</span></button>)}
          </div>
        ))}
        </div>
        )}
      </>)}
    </div>
  )
}
