// V38-UI-IDE-CM6 Lazy-loaded CodeMirror 6 Code Surface boundary (0 main-bundle leak, 0 .wasm).
// Dynamically imports `./ide/Cm6CodeSurface` so zero `@codemirror/*` or `@lezer/*` enters `index-*.js`.
import { Suspense, forwardRef, lazy } from 'react'
import { useTranslation } from 'react-i18next'
import type { Cm6CodeSurfaceProps, Cm6SurfaceHandle } from './ide/Cm6CodeSurface'

const LazyCm6CodeSurface = lazy(() => import('./ide/Cm6CodeSurface'))

export type { Cm6SelectionSnippet, Cm6SurfaceHandle } from './ide/Cm6CodeSurface'

export interface IdeCodeSurfaceProps
  extends Omit<Cm6CodeSurfaceProps, 'wordWrap'> {
  wordWrap?: boolean
  onViewReady?: (stateKey: string) => void
}

export const IdeCodeSurface = forwardRef<Cm6SurfaceHandle, IdeCodeSurfaceProps>(
  function IdeCodeSurface({ wordWrap = false, onViewReady, ...rest }, ref) {
    const { t } = useTranslation()
    return (
      <Suspense
        fallback={
          <div
            data-slot="ide-code-surface"
            data-ide-surface-mode="loading"
            className="flex min-h-0 flex-1 items-center justify-center bg-surface text-[12px] text-ink-3"
          >
            {t('ide.loading')}
          </div>
        }
      >
        <LazyCm6CodeSurface ref={ref} wordWrap={wordWrap} onViewReady={onViewReady} {...rest} />
      </Suspense>
    )
  },
)
