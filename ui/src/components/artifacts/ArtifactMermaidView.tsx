// Wave 3.4B Dynamically Lazy-Loaded Mermaid Diagram Renderer (D42-2).
// Security & memory invariants:
// - STRICT `await import('mermaid')` dynamic lazy load (zero bytes in main entry bundle, 0 B idle RAM).
// - Locked `securityLevel: 'strict'` + `flowchart: { htmlLabels: false }`.
// - Rendered SVG is passed through DOMPurify + `ArtifactSvgCanvas` (`<img src={blobUrl}>`).
// - Syntax/render errors automatically trigger graceful fallback to Source view + `--orange` notice.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useAppStore } from '@/store'
import { Spinner } from '@/components/ui/spinner'
import { ArtifactSvgCanvas } from './ArtifactSvgCanvas'

let renderCounter = 0

export interface ArtifactMermaidViewProps {
  source: string
  title: string
  onFallback: (reason: string) => void
  onExportSvg?: (sanitizedSvg: string) => void
  onExportPng?: (pngBase64: string) => void
}

export function ArtifactMermaidView({
  source,
  title,
  onFallback,
  onExportSvg,
  onExportPng,
}: ArtifactMermaidViewProps) {
  const { t } = useTranslation()
  const themePref = useAppStore((s) => s.themePref)
  const renderKey = `${source}\0${themePref}`
  const [renderState, setRenderState] = useState<{ key: string; svg: string | null }>({
    key: '',
    svg: null,
  })
  const loading = renderState.key !== renderKey
  const renderedSvg = renderState.key === renderKey ? renderState.svg : null

  useEffect(() => {
    let cancelled = false

    const isDark =
      themePref === 'dark' ||
      themePref === 'night' ||
      (typeof document !== 'undefined' &&
        (document.documentElement.dataset.theme === 'dark' ||
          document.documentElement.dataset.theme === 'night'))

    void (async () => {
      try {
        const mermaidMod = await import('mermaid')
        const mermaid = mermaidMod.default ?? mermaidMod
        if (cancelled) return
        const config = {
          startOnLoad: false,
          securityLevel: 'strict' as const,
          theme: (isDark ? 'dark' : 'neutral') as 'dark' | 'neutral',
          flowchart: { htmlLabels: false },
        }
        mermaid.initialize(config as Parameters<typeof mermaid.initialize>[0])
        const renderId = `hx-mermaid-${++renderCounter}`
        const { svg } = await mermaid.render(renderId, source)
        if (cancelled) return
        if (!svg || !svg.trim()) {
          setRenderState({ key: renderKey, svg: null })
          onFallback(t('artifacts.fallbackMermaidError'))
          return
        }
        setRenderState({ key: renderKey, svg })
      } catch {
        if (!cancelled) {
          setRenderState({ key: renderKey, svg: null })
          onFallback(t('artifacts.fallbackMermaidError'))
        }
      }
    })()

    return () => {
      cancelled = true
    }
  }, [renderKey, source, themePref, onFallback, t])

  if (loading) {
    return (
      <div
        data-slot="artifact-mermaid-loading"
        className="flex h-full items-center justify-center gap-2 text-[12px] text-ink-3"
      >
        <Spinner size={14} />
        <span>{t('artifacts.mermaidLoading')}</span>
      </div>
    )
  }

  if (!renderedSvg) return null

  return (
    <div data-slot="artifact-mermaid-view" className="h-full min-h-0">
      <ArtifactSvgCanvas
        svg={renderedSvg}
        title={title}
        onExportSvg={onExportSvg}
        onExportPng={onExportPng}
        onFallback={onFallback}
      />
    </div>
  )
}
